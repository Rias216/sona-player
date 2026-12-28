package app.sona.player;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;

import androidx.annotation.Nullable;
import androidx.media3.common.AudioAttributes;
import androidx.media3.common.C;
import androidx.media3.common.MediaItem;
import androidx.media3.common.Player;
import androidx.media3.common.Timeline;
import androidx.media3.common.audio.AudioProcessor;
import androidx.media3.common.audio.BaseAudioProcessor;
import androidx.media3.common.util.UnstableApi;
import androidx.media3.datasource.DefaultDataSource;
import androidx.media3.datasource.DefaultHttpDataSource;
import androidx.media3.datasource.TransferListener;
import androidx.media3.exoplayer.ExoPlayer;
import androidx.media3.exoplayer.DefaultRenderersFactory;
import androidx.media3.exoplayer.audio.AudioSink;
import androidx.media3.exoplayer.audio.DefaultAudioSink;
import androidx.media3.exoplayer.drm.DrmSessionManagerProvider;
import androidx.media3.exoplayer.source.CompositeMediaSource;
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory;
import androidx.media3.exoplayer.source.ForwardingTimeline;
import androidx.media3.exoplayer.source.MediaPeriod;
import androidx.media3.exoplayer.source.MediaSource;
import androidx.media3.exoplayer.upstream.Allocator;
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy;
import androidx.media3.session.MediaSession;
import androidx.media3.session.MediaSessionService;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

@UnstableApi
public final class PlaybackService extends MediaSessionService {
    static final String TRACK_SCHEME = "sona-track";
    private static final String STREAM_USER_AGENT = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) "
            + "AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

    static { System.loadLibrary("sona_android"); }

    private final ExecutorService resolver = Executors.newFixedThreadPool(2);
    private final Handler historyHandler = new Handler(Looper.getMainLooper());
    private final Runnable historyTick = this::sampleHistory;
    private boolean queueDirty;
    private boolean transition;
    private boolean transitionEnded;
    private boolean findingAutoplay;
    private long revision;
    private MediaSession session;
    private SongBlend songBlend;

    @Override public void onCreate() {
        super.onCreate();
        DefaultHttpDataSource.Factory http = new DefaultHttpDataSource.Factory()
                .setUserAgent(STREAM_USER_AGENT);
        DefaultMediaSourceFactory sources = new DefaultMediaSourceFactory(
                new DefaultDataSource.Factory(this, http));
        CatalogMediaSourceFactory catalogSources = new CatalogMediaSourceFactory(sources);
        ExoPlayer player = new ExoPlayer.Builder(this, renderers(0))
                .setUseLazyPreparation(true)
                .setMediaSourceFactory(catalogSources)
                .setAudioAttributes(AudioAttributes.DEFAULT, true)
                .setHandleAudioBecomingNoisy(true)
                .setWakeMode(C.WAKE_MODE_NETWORK)
                .build();
        PendingIntent openApp = PendingIntent.getActivity(this, 0,
                new Intent(this, SonaActivity.class), PendingIntent.FLAG_IMMUTABLE);
        session = new MediaSession.Builder(this, player)
                .setSessionActivity(openApp)
                .setCallback(new MediaSession.Callback() {
                    @Override public MediaSession.ConnectionResult onConnect(
                            MediaSession session, MediaSession.ControllerInfo controller) {
                        if (getPackageName().equals(controller.getPackageName())) {
                            return MediaSession.Callback.super.onConnect(session, controller);
                        }
                        if (!controller.isTrusted() && !session.isMediaNotificationController(controller)) {
                            return MediaSession.ConnectionResult.reject();
                        }
                        Player.Commands commands = MediaSession.ConnectionResult.DEFAULT_PLAYER_COMMANDS
                                .buildUpon()
                                .remove(Player.COMMAND_SET_MEDIA_ITEM)
                                .remove(Player.COMMAND_CHANGE_MEDIA_ITEMS)
                                .build();
                        return new MediaSession.ConnectionResult.AcceptedResultBuilder(session)
                                .setAvailablePlayerCommands(commands).build();
                    }
                })
                .build();
        player.addListener(new Player.Listener() {
            @Override public void onMediaItemTransition(@Nullable MediaItem item, int reason) {
                transitionEnded = reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO
                        || reason == Player.MEDIA_ITEM_TRANSITION_REASON_REPEAT;
                nativeAudioTrack(0, item == null ? "" : item.mediaId);
            }

            @Override public void onEvents(Player player, Player.Events events) {
                queueDirty |= events.contains(Player.EVENT_TIMELINE_CHANGED);
                transition |= events.contains(Player.EVENT_MEDIA_ITEM_TRANSITION);
                if (queueDirty || transition) revision++;
                if (events.containsAny(Player.EVENT_MEDIA_ITEM_TRANSITION, Player.EVENT_IS_PLAYING_CHANGED,
                        Player.EVENT_POSITION_DISCONTINUITY, Player.EVENT_REPEAT_MODE_CHANGED,
                        Player.EVENT_SHUFFLE_MODE_ENABLED_CHANGED,
                        Player.EVENT_TIMELINE_CHANGED, Player.EVENT_PLAYBACK_STATE_CHANGED)) {
                    sampleHistory();
                }
            }
        });
        songBlend = new SongBlend(player, () -> {
            ExoPlayer overlay = new ExoPlayer.Builder(this, renderers(1))
                    .setMediaSourceFactory(catalogSources)
                    .setAudioAttributes(AudioAttributes.DEFAULT, false)
                    .build();
            overlay.addListener(new Player.Listener() {
                @Override public void onMediaItemTransition(@Nullable MediaItem item, int reason) {
                    nativeAudioTrack(1, item == null ? "" : item.mediaId);
                }
            });
            return overlay;
        });
        // Read the previous Android-only format once when upgrading.
        SharedPreferences legacy = getSharedPreferences("sona-playback", MODE_PRIVATE);
        nativeRestore(player, getFilesDir().getAbsolutePath(), legacy.getString("queue", "[]"),
                legacy.getInt("index", 0), legacy.getLong("position", 0));
    }

    @Nullable @Override public MediaSession onGetSession(MediaSession.ControllerInfo controller) {
        return session;
    }

    @Override public void onDestroy() {
        historyHandler.removeCallbacks(historyTick);
        if (songBlend != null) songBlend.release();
        if (session != null) {
            nativeSample(session.getPlayer(), queueDirty, transition, transitionEnded, true);
            session.getPlayer().release();
            session.release();
            session = null;
        }
        resolver.shutdown();
        super.onDestroy();
    }

    static native String nativeResolve(String directory, String id, String track);
    static native void nativeRelease(long token);
    private static native void nativeRestore(Player player, String directory, String legacy, int index, long position);
    private static native boolean nativeSample(Player player, boolean dirty, boolean transition,
                                               boolean ended, boolean closing);
    private static native List<MediaItem> nativeAutoplay();
    private static native boolean nativeEndlessEnabled();
    private static native void nativeAudioTrack(int slot, String id);
    private static native void nativeAudioFlush(int slot);
    private static native boolean nativeAudioProcess(int slot, ByteBuffer input, int offset, ByteBuffer output,
                                                     int size, int sampleRate, int channels);

    private void sampleHistory() {
        historyHandler.removeCallbacks(historyTick);
        if (session == null) return;
        Player player = session.getPlayer();
        boolean extend = nativeSample(player, queueDirty, transition, transitionEnded, false);
        queueDirty = transition = transitionEnded = false;
        if (player.isPlaying()) historyHandler.postDelayed(historyTick, 8000);
        if (!extend || findingAutoplay) return;
        findingAutoplay = true;
        long expected = revision;
        resolver.execute(() -> {
            List<MediaItem> items = nativeAutoplay();
            historyHandler.post(() -> {
                findingAutoplay = false;
                if (session == null || revision != expected || items == null || items.isEmpty()
                        || !nativeEndlessEnabled() || player.getRepeatMode() == Player.REPEAT_MODE_ONE) return;
                int count = player.getMediaItemCount();
                boolean ended = player.getPlaybackState() == Player.STATE_ENDED;
                player.addMediaItems(items);
                if (ended && player.getPlayWhenReady()) player.seekToDefaultPosition(count);
            });
        });
    }

    private DefaultRenderersFactory renderers(int slot) {
        return new DefaultRenderersFactory(this) {
            @Override protected AudioSink buildAudioSink(Context context, boolean floatOutput,
                                                         boolean playbackParameters) {
                return new DefaultAudioSink.Builder(context)
                        .setAudioProcessors(new AudioProcessor[]{new SonaAudioProcessor(slot)})
                        .setEnableAudioOutputPlaybackParameters(playbackParameters)
                        .build();
            }
        };
    }

    private static final class SonaAudioProcessor extends BaseAudioProcessor {
        private final int slot;

        SonaAudioProcessor(int slot) { this.slot = slot; }

        @Override public AudioFormat onConfigure(AudioFormat input) {
            return input.encoding == C.ENCODING_PCM_16BIT ? input : AudioFormat.NOT_SET;
        }

        @Override public void queueInput(ByteBuffer input) {
            int size = input.remaining();
            if (size == 0) return;
            ByteBuffer output = replaceOutputBuffer(size);
            if (nativeAudioProcess(slot, input, input.position(), output, size,
                    inputAudioFormat.sampleRate, inputAudioFormat.channelCount)) {
                input.position(input.limit());
                output.position(size);
            } else {
                output.put(input);
            }
            output.flip();
        }

        @Override public void onFlush() {
            nativeAudioFlush(slot);
        }
    }

    private final class CatalogMediaSourceFactory implements MediaSource.Factory {
        private final DefaultMediaSourceFactory delegate;

        CatalogMediaSourceFactory(DefaultMediaSourceFactory delegate) { this.delegate = delegate; }

        @Override public MediaSource createMediaSource(MediaItem item) {
            Uri uri = item.localConfiguration == null ? null : item.localConfiguration.uri;
            if (uri != null && TRACK_SCHEME.equals(uri.getScheme())) {
                return new CatalogMediaSource(item, delegate);
            }
            return delegate.createMediaSource(item);
        }

        @Override public int[] getSupportedTypes() { return delegate.getSupportedTypes(); }

        @Override public CatalogMediaSourceFactory setDrmSessionManagerProvider(
                DrmSessionManagerProvider provider) {
            delegate.setDrmSessionManagerProvider(provider);
            return this;
        }

        @Override public CatalogMediaSourceFactory setLoadErrorHandlingPolicy(
                LoadErrorHandlingPolicy policy) {
            delegate.setLoadErrorHandlingPolicy(policy);
            return this;
        }
    }

    // ExoPlayer prepares the source on demand and waits for its first timeline.
    // The Rust resolver runs off the playback thread and chooses MP4 or HLS.
    private final class CatalogMediaSource extends CompositeMediaSource<Void> {
        private final MediaItem original;
        private final MediaSource.Factory factory;
        private MediaSource child;
        private IOException failure;
        private int generation;
        private long token;

        CatalogMediaSource(MediaItem original, MediaSource.Factory factory) {
            this.original = original;
            this.factory = factory;
        }

        @Override public MediaItem getMediaItem() { return original; }

        @Override public boolean isSingleWindow() { return true; }

        @Override protected void prepareSourceInternal(@Nullable TransferListener listener) {
            super.prepareSourceInternal(listener);
            Handler playbackThread = new Handler(Looper.myLooper());
            int request = ++generation;
            String directory = getFilesDir().getAbsolutePath();
            resolver.execute(() -> {
                try {
                    String track = original.mediaMetadata.extras == null ? ""
                            : original.mediaMetadata.extras.getString(SonaActivity.TRACK_JSON, "");
                    String json = nativeResolve(directory, original.mediaId, track);
                    if (json == null) throw new IOException("Could not open this track");
                    JSONObject result = new JSONObject(json);
                    if (result.has("error")) throw new IOException(result.getString("error"));
                    long lease = result.getLong("token");
                    String uri = result.getString("uri");
                    String mime = result.getString("mime");
                    if (!playbackThread.post(() -> open(request, lease, uri, mime))) {
                        nativeRelease(lease);
                    }
                } catch (IOException | JSONException error) {
                    playbackThread.post(() -> {
                        if (generation == request) failure = new IOException(error.getMessage(), error);
                    });
                }
            });
        }

        private void open(int request, long lease, String uri, String mime) {
            if (generation != request) {
                nativeRelease(lease);
                return;
            }
            token = lease;
            child = factory.createMediaSource(original.buildUpon().setUri(uri).setMimeType(mime).build());
            prepareChildSource(null, child);
        }

        @Override public void maybeThrowSourceInfoRefreshError() throws IOException {
            if (failure != null) throw failure;
            super.maybeThrowSourceInfoRefreshError();
        }

        @Override protected void onChildSourceInfoRefreshed(Void id, MediaSource source, Timeline timeline) {
            refreshSourceInfo(new ForwardingTimeline(timeline) {
                @Override public Window getWindow(int index, Window window, long projectionUs) {
                    super.getWindow(index, window, projectionUs);
                    window.mediaItem = original;
                    return window;
                }
            });
        }

        @Override public MediaPeriod createPeriod(MediaPeriodId id, Allocator allocator, long startUs) {
            return child.createPeriod(id, allocator, startUs);
        }

        @Override public void releasePeriod(MediaPeriod period) { child.releasePeriod(period); }

        @Override protected void releaseSourceInternal() {
            ++generation;
            super.releaseSourceInternal();
            nativeRelease(token);
            child = null;
            token = 0;
            failure = null;
        }
    }
}
