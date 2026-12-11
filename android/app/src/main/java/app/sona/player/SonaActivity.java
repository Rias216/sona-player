package app.sona.player;

import android.Manifest;
import android.animation.ValueAnimator;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.pm.PackageManager;
import android.os.PersistableBundle;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import android.window.SplashScreenView;
import android.view.animation.PathInterpolator;

import androidx.media3.common.C;
import androidx.media3.common.MediaItem;
import androidx.media3.common.MediaMetadata;
import androidx.media3.common.PlaybackException;
import androidx.media3.common.Player;
import androidx.media3.common.util.UnstableApi;
import androidx.media3.session.MediaController;
import androidx.media3.session.SessionToken;

import com.google.common.util.concurrent.ListenableFuture;

import dev.gpui.mobile.GpuiInputActivity;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutionException;

@UnstableApi
public final class SonaActivity extends GpuiInputActivity {
    static final String TRACK_JSON = "sona.track";
    private static final int REQ_CAMERA_PERMISSION = 1001;
    private static final int REQ_QR_SCAN = 1002;
    private static final int REQ_IMAGE = 1003;
    private static final int MAX_IMAGE_BYTES = 16 * 1024 * 1024;
    private int imagePurpose;
    private long imageRequest;
    private final ArrayDeque<Runnable> pending = new ArrayDeque<>();
    private ListenableFuture<MediaController> connection;
    private MediaController controller;
    private boolean queueDirty;
    private boolean started;
    private boolean keepPlaybackConnection;
    private static boolean sonaBackEnabled;
    private OnBackInvokedCallback backCallback;
    private static boolean firstFrameDrawn;
    private static boolean reduceLaunchMotion;
    private SplashScreenView launchSplash;
    private final Runnable releaseLaunchSplash = this::revealSona;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            getSplashScreen().setOnExitAnimationListener(splash -> {
                launchSplash = splash;
                if (firstFrameDrawn) {
                    revealSona();
                } else {
                    splash.postDelayed(releaseLaunchSplash, 4000L);
                }
            });
        }
        if (state != null) {
            imagePurpose = state.getInt("sona.imagePurpose");
            imageRequest = state.getLong("sona.imageRequest");
        }
        refreshBackCallback();
        acceptSharedLink(getIntent());
    }

    public void completeSonaLaunch(boolean reduceMotion) {
        runOnUiThread(() -> {
            firstFrameDrawn = true;
            reduceLaunchMotion = reduceMotion;
            if (isDestroyed()) return;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) revealSona();
            reportFullyDrawn();
        });
    }

    @android.annotation.TargetApi(Build.VERSION_CODES.S)
    private void revealSona() {
        SplashScreenView splash = launchSplash;
        if (splash == null) return;
        launchSplash = null;
        splash.removeCallbacks(releaseLaunchSplash);
        splash.postOnAnimation(() -> {
            if (reduceLaunchMotion || !ValueAnimator.areAnimatorsEnabled()) {
                splash.remove();
            } else {
                splash.animate().alpha(0f).setDuration(240L)
                        .setInterpolator(new PathInterpolator(0.23f, 0.62f, 0.35f, 1f))
                        .withEndAction(splash::remove).start();
            }
        });
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("sona.imagePurpose", imagePurpose);
        state.putLong("sona.imageRequest", imageRequest);
    }

    public void pickSonaImage(int purpose, long request) {
        runOnUiThread(() -> {
            imagePurpose = purpose;
            imageRequest = request;
            try {
                Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("image/*");
                startActivityForResult(picker, REQ_IMAGE);
            } catch (ActivityNotFoundException error) {
                nativeImagePicked(purpose, request, null);
            }
        });
    }

    public void prepareSongWaveform(String id, long generation) {
        WaveformSampler.request(getApplicationContext(), id, generation);
    }

    private void readPickedImage(Uri uri, int purpose, long request) {
        new Thread(() -> {
            byte[] data = null;
            try (InputStream input = getContentResolver().openInputStream(uri);
                 ByteArrayOutputStream output = new ByteArrayOutputStream()) {
                if (input != null) {
                    byte[] buffer = new byte[16384];
                    for (int count; (count = input.read(buffer)) != -1;) {
                        if (output.size() + count > MAX_IMAGE_BYTES) throw new IOException("Image too large");
                        output.write(buffer, 0, count);
                    }
                    data = output.toByteArray();
                }
            } catch (IOException | SecurityException error) {
                android.util.Log.w("Sona", "Could not read the selected image", error);
            }
            nativeImagePicked(purpose, request, data);
        }, "Sona image picker").start();
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        acceptSharedLink(intent);
    }

    private void acceptSharedLink(Intent intent) {
        if (Intent.ACTION_SEND.equals(intent.getAction())) {
            CharSequence shared = intent.getCharSequenceExtra(Intent.EXTRA_TEXT);
            if (shared != null && shared.length() <= 8192) nativeSharedLink(shared.toString());
        }
    }

    public void copyDeviceCode(String code) {
        runOnUiThread(() -> {
            ClipData clip = ClipData.newPlainText("Sona device code", code);
            PersistableBundle extras = new PersistableBundle();
            extras.putBoolean("android.content.extra.IS_SENSITIVE", true);
            clip.getDescription().setExtras(extras);
            getSystemService(ClipboardManager.class).setPrimaryClip(clip);
        });
    }

    public String readDeviceCode() {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        ClipData clip = clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) return "";
        CharSequence text = clip.getItemAt(0).getText();
        return text == null ? "" : text.toString();
    }

    public void openDeviceScanner() {
        runOnUiThread(() -> {
            if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                launchQrScanner();
            } else {
                requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA_PERMISSION);
            }
        });
    }

    private void launchQrScanner() {
        try {
            startActivityForResult(new Intent(this, QrScannerActivity.class), REQ_QR_SCAN);
        } catch (ActivityNotFoundException error) {
            nativeQrScanFailed("Could not open the QR scanner.");
        }
    }

    @Override public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode != REQ_CAMERA_PERMISSION) return;
        if (grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
            launchQrScanner();
        } else {
            boolean blocked = !shouldShowRequestPermissionRationale(Manifest.permission.CAMERA);
            nativeQrScanFailed(blocked
                    ? "Allow camera access in Android Settings to scan QR codes, or use a code below."
                    : "Camera permission is needed to scan QR codes.");
        }
    }

    @Override protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_IMAGE && resultCode == RESULT_OK && data != null && data.getData() != null) {
            readPickedImage(data.getData(), imagePurpose, imageRequest);
            return;
        }
        if (requestCode != REQ_QR_SCAN) return;
        if (resultCode == RESULT_OK && data != null) {
            String code = data.getStringExtra(QrScannerActivity.EXTRA_CODE);
            if (code != null && !code.isEmpty()) {
                nativeQrScanned(code);
            }
        } else if (data != null) {
            String error = data.getStringExtra(QrScannerActivity.EXTRA_ERROR);
            if (error != null && !error.isEmpty()) {
                nativeQrScanFailed(error);
            }
        }
    }

    public String protectSyncIdentity(String value, boolean encrypt) {
        final String alias = "sona-friends-identity-v1";
        byte[] input = null;
        byte[] output = null;
        try {
            KeyStore store = KeyStore.getInstance("AndroidKeyStore");
            store.load(null);
            if (encrypt && !store.containsAlias(alias)) {
                KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
                generator.init(new KeyGenParameterSpec.Builder(alias,
                        KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                        .build());
                generator.generateKey();
            }
            SecretKey key = (SecretKey) store.getKey(alias, null);
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            input = Base64.decode(value, Base64.NO_WRAP);
            if (encrypt) {
                cipher.init(Cipher.ENCRYPT_MODE, key);
                byte[] nonce = cipher.getIV();
                byte[] encrypted = cipher.doFinal(input);
                output = Arrays.copyOf(nonce, nonce.length + encrypted.length);
                System.arraycopy(encrypted, 0, output, nonce.length, encrypted.length);
            } else {
                if (input.length < 28) return "";
                cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, input, 0, 12));
                output = cipher.doFinal(input, 12, input.length - 12);
            }
            return Base64.encodeToString(output, Base64.NO_WRAP);
        } catch (Exception error) {
            return "";
        } finally {
            if (input != null) Arrays.fill(input, (byte) 0);
            if (output != null) Arrays.fill(output, (byte) 0);
        }
    }

    public void shareTrack(String url) {
        runOnUiThread(() -> {
            Intent share = new Intent(Intent.ACTION_SEND).setType("text/plain")
                    .putExtra(Intent.EXTRA_TEXT, url);
            startActivity(Intent.createChooser(share, null));
        });
    }

    @Override protected void onStart() {
        super.onStart();
        started = true;
        if (connection != null) {
            publish();
            return;
        }
        SessionToken token = new SessionToken(this, new ComponentName(this, PlaybackService.class));
        ListenableFuture<MediaController> request = new MediaController.Builder(this, token).buildAsync();
        connection = request;
        request.addListener(() -> {
            if (connection != request) return;
            try {
                controller = request.get();
                queueDirty = true;
                controller.addListener(new Player.Listener() {
                    @Override public void onEvents(Player player, Player.Events events) {
                        if (player != controller) return;
                        queueDirty |= events.contains(Player.EVENT_TIMELINE_CHANGED);
                        publish();
                    }
                });
                while (!pending.isEmpty()) pending.removeFirst().run();
                publish();
            } catch (ExecutionException error) {
                pending.clear();
                publishError("Could not connect to the playback service");
            } catch (InterruptedException error) {
                Thread.currentThread().interrupt();
            }
        }, task -> new Handler(Looper.getMainLooper()).post(task));
    }

    @Override protected void onStop() {
        started = false;
        if (!keepPlaybackConnection) releasePlaybackController();
        super.onStop();
    }

    public void setKeepPlaybackConnection(boolean keep) {
        runOnUiThread(() -> {
            keepPlaybackConnection = keep;
            if (!keep && !started) releasePlaybackController();
        });
    }

    private void releasePlaybackController() {
        if (connection != null) MediaController.releaseFuture(connection);
        connection = null;
        controller = null;
        pending.clear();
    }

    public void setSonaBackEnabled(boolean enabled) {
        runOnUiThread(() -> {
            sonaBackEnabled = enabled;
            refreshBackCallback();
        });
    }

    private void refreshBackCallback() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || isDestroyed()) return;
        if (sonaBackEnabled && backCallback == null) {
            backCallback = SonaActivity::nativeBack;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, backCallback);
        } else if (!sonaBackEnabled && backCallback != null) {
            removeBackCallback();
        }
    }

    private void removeBackCallback() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallback = null;
        }
    }

    @Override protected void onDestroy() {
        releasePlaybackController();
        removeBackCallback();
        super.onDestroy();
    }

    public void sonaHaptic(int kind) {
        runOnUiThread(() -> {
            android.view.View decor = getWindow() != null ? getWindow().getDecorView() : null;
            if (decor == null) return;
            int constant = switch (kind) {
                case 0 -> android.view.HapticFeedbackConstants.CLOCK_TICK;
                case 2 -> android.view.HapticFeedbackConstants.LONG_PRESS;
                default -> android.view.HapticFeedbackConstants.CONTEXT_CLICK;
            };
            decor.performHapticFeedback(constant);
        });
    }

    @Override public void onBackPressed() {
        if (sonaBackEnabled) nativeBack();
        else super.onBackPressed();
    }

    public void playbackCommand(String command, String payload, long value) {
        runOnUiThread(() -> {
            if (controller != null) runCommand(command, payload, value);
            else if (connection != null && pending.size() < 32) {
                pending.addLast(() -> runCommand(command, payload, value));
            }
        });
    }

    private void runCommand(String command, String payload, long value) {
        MediaController player = controller;
        try {
            switch (command) {
                case "snapshot" -> {
                    queueDirty = true;
                    publish();
                }
                case "replace" -> {
                    List<MediaItem> items = parseItems(payload);
                    if (items.isEmpty() || value < 0 || value >= items.size()) return;
                    player.setMediaItems(items, (int) value, C.TIME_UNSET);
                    player.prepare();
                    player.play();
                }
                case "syncPlay", "syncPause" -> {
                    List<MediaItem> items = parseItems(payload);
                    if (items.size() != 1) return;
                    player.setMediaItems(items, 0, value);
                    player.setPlayWhenReady(command.equals("syncPlay"));
                    player.prepare();
                }
                case "append", "playNext" -> {
                    List<MediaItem> items = parseItems(payload);
                    if (player.getMediaItemCount() == 0) {
                        player.addMediaItems(items);
                        player.prepare();
                    } else if (command.equals("playNext")) {
                        player.addMediaItems(player.getCurrentMediaItemIndex() + 1, items);
                    } else {
                        player.addMediaItems(items);
                    }
                }
                case "jump" -> {
                    if (value >= player.getMediaItemCount()) return;
                    player.seekToDefaultPosition((int) value);
                    if (player.getPlaybackState() == Player.STATE_IDLE) player.prepare();
                    player.play();
                }
                case "remove" -> {
                    if (value < player.getMediaItemCount()) player.removeMediaItem((int) value);
                }
                case "move" -> {
                    int from = Integer.parseInt(payload);
                    if (from >= 0 && from < player.getMediaItemCount() && value < player.getMediaItemCount()) {
                        player.moveMediaItem(from, (int) value);
                    }
                }
                case "clearUpcoming" -> player.removeMediaItems(
                        Math.max(0, player.getCurrentMediaItemIndex() + 1), player.getMediaItemCount());
                case "toggle" -> {
                    if (player.getPlayWhenReady() && player.getPlaybackState() != Player.STATE_ENDED
                            && player.getPlaybackState() != Player.STATE_IDLE) {
                        player.pause();
                    } else {
                        if (player.getPlaybackState() == Player.STATE_ENDED) player.seekTo(0);
                        if (player.getPlaybackState() == Player.STATE_IDLE) player.prepare();
                        player.play();
                    }
                }
                case "seek" -> {
                    int index = player.getCurrentMediaItemIndex();
                    if (index >= 0 && index < player.getMediaItemCount()) {
                        if (player.getPlaybackState() == Player.STATE_IDLE) player.prepare();
                        player.seekTo(index, value);
                    }
                }
                case "play" -> {
                    if (player.getPlaybackState() == Player.STATE_IDLE) player.prepare();
                    player.play();
                }
                case "pause" -> player.pause();
                case "next" -> player.seekToNextMediaItem();
                case "previous" -> player.seekToPrevious();
                case "shuffle" -> player.setShuffleModeEnabled(value != 0);
                case "repeat" -> player.setRepeatMode((int) value);
                case "volume" -> player.setVolume(Math.max(0f, Math.min(1f, value / 1000f)));
                default -> throw new IllegalArgumentException("Unknown playback command");
            }
        } catch (JSONException | IllegalArgumentException error) {
            publishError(error.getMessage());
        }
    }

    static List<MediaItem> parseItems(String payload) throws JSONException {
        JSONArray json = new JSONArray(payload);
        List<MediaItem> items = new ArrayList<>(json.length());
        for (int i = 0; i < json.length(); i++) {
            JSONObject track = json.getJSONObject(i);
            String id = track.getString("id");
            Bundle extras = new Bundle();
            extras.putString(TRACK_JSON, track.toString());
            MediaMetadata.Builder metadata = new MediaMetadata.Builder()
                    .setTitle(track.getString("title"))
                    .setArtist(track.getString("artist"))
                    .setAlbumTitle(track.optString("album"))
                    .setMediaType(MediaMetadata.MEDIA_TYPE_MUSIC)
                    .setExtras(extras);
            String artwork = track.optString("thumbnail");
            if (!artwork.startsWith("https://")) artwork = "https://i.ytimg.com/vi/" + id + "/hqdefault.jpg";
            metadata.setArtworkUri(Uri.parse(artwork));
            items.add(new MediaItem.Builder()
                    .setMediaId(id)
                    .setUri(new Uri.Builder().scheme(PlaybackService.TRACK_SCHEME).authority(id).build())
                    .setMediaMetadata(metadata.build())
                    .build());
        }
        return items;
    }

    private void publish() {
        MediaController player = controller;
        if (player == null) return;
        try {
            JSONObject state = new JSONObject();
            String queue = queueDirty ? serializeQueue(player) : null;
            PlaybackException failure = player.getPlayerError();
            if (failure != null) {
                Throwable cause = failure;
                while (cause.getCause() != null) cause = cause.getCause();
                state.put("error", cause.getMessage());
            }
            state.put("index", Math.max(0, player.getCurrentMediaItemIndex()));
            state.put("playing", player.isPlaying());
            state.put("wants_play", player.getPlayWhenReady());
            state.put("buffering", player.getPlaybackState() == Player.STATE_BUFFERING);
            state.put("ended", player.getPlaybackState() == Player.STATE_ENDED);
            state.put("has_next", player.hasNextMediaItem());
            state.put("position", Math.max(0L, player.getCurrentPosition()));
            state.put("duration", Math.max(0L, player.getDuration()));
            state.put("shuffle", player.getShuffleModeEnabled());
            state.put("repeat", player.getRepeatMode());
            if (nativePlaybackSnapshot(state.toString(), queue)) queueDirty = false;
        } catch (JSONException error) {
            queueDirty = true;
            publishError(error.getMessage());
        }
    }

    static String serializeQueue(Player player) throws JSONException {
        StringBuilder queue = new StringBuilder("[");
        int count = player.getMediaItemCount();
        for (int i = 0; i < count; i++) {
            Bundle extras = player.getMediaItemAt(i).mediaMetadata.extras;
            String track = extras == null ? null : extras.getString(TRACK_JSON);
            if (track == null) throw new JSONException("Player item is missing its track metadata");
            if (i > 0) queue.append(',');
            queue.append(track);
        }
        return queue.append(']').toString();
    }

    private void publishError(String message) {
        nativePlaybackError(message == null ? "Playback command failed" : message);
    }

    private static native boolean nativePlaybackSnapshot(String json, String queue);
    private static native void nativePlaybackError(String message);
    private static native void nativeBack();
    private static native void nativeSharedLink(String text);
    private static native void nativeQrScanned(String code);
    private static native void nativeQrScanFailed(String reason);
    private static native void nativeImagePicked(int purpose, long request, byte[] data);
}
