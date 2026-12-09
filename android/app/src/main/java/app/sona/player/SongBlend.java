package app.sona.player;

import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;

import androidx.annotation.Nullable;
import androidx.media3.common.MediaItem;
import androidx.media3.common.Player;
import androidx.media3.common.util.UnstableApi;
import androidx.media3.exoplayer.ExoPlayer;

import java.util.function.Supplier;

@UnstableApi
final class SongBlend implements Player.Listener {
    private static final long PREPARE_LEAD_MS = 5_000;
    private static final long HANDOFF_TIMEOUT_MS = 1_500;
    private static final long HANDOFF_FADE_MS = 90;

    private final ExoPlayer player;
    private final Supplier<ExoPlayer> createPreview;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable tick = this::step;
    private ExoPlayer preview;
    private String outgoing;
    private String incoming;
    private long blendWindow;
    private long handoffAt;
    private long returnAt;
    private boolean handoffSeekSent;
    private boolean fading;
    private boolean settingLevels;
    private float appVolume;

    SongBlend(ExoPlayer player, Supplier<ExoPlayer> createPreview) {
        this.player = player;
        this.createPreview = createPreview;
        appVolume = player.getVolume();
        player.addListener(this);
    }

    @Override public void onPlaybackStateChanged(int state) { schedule(0); }
    @Override public void onIsPlayingChanged(boolean playing) { schedule(0); }
    @Override public void onTimelineChanged(androidx.media3.common.Timeline timeline, int reason) {
        schedule(0);
    }

    @Override public void onVolumeChanged(float volume) {
        if (!settingLevels) appVolume = volume;
    }

    @Override public void onMediaItemTransition(@Nullable MediaItem item, int reason) {
        if (reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO && item != null
                && incoming != null && incoming.equals(item.mediaId) && fading
                && preview != null && preview.isPlaying()) {
            long transition = SystemClock.elapsedRealtime();
            handoffAt = transition;
            handoffSeekSent = false;
            levels(0f, appVolume);
            handler.post(() -> {
                if (handoffAt != transition || preview == null) return;
                player.seekTo(preview.getCurrentPosition());
                handoffSeekSent = true;
                schedule(0);
            });
        } else {
            discardPreview();
        }
        schedule(0);
    }

    @Override public void onPositionDiscontinuity(Player.PositionInfo before, Player.PositionInfo after, int reason) {
        if (reason == Player.DISCONTINUITY_REASON_SEEK) {
            if (handoffAt == 0) discardPreview();
            schedule(0);
        }
    }

    void release() {
        handler.removeCallbacksAndMessages(null);
        player.removeListener(this);
        discardPreview();
    }

    private void schedule(long delay) {
        handler.removeCallbacks(tick);
        handler.postDelayed(tick, delay);
    }

    private void step() {
        long configured = nativeBlendTime();
        if (configured == 0 || !player.getPlayWhenReady() || player.getPlayerError() != null) {
            discardPreview();
            if (player.isPlaying()) schedule(1000);
            return;
        }
        if (handoffAt != 0) {
            handBackToPlayer();
            return;
        }
        int next = player.getNextMediaItemIndex();
        MediaItem current = player.getCurrentMediaItem();
        long duration = player.getDuration();
        if (next < 0 || current == null || duration <= 0 || player.getRepeatMode() == Player.REPEAT_MODE_ONE) {
            discardPreview();
            if (player.isPlaying()) schedule(1000);
            return;
        }
        MediaItem following = player.getMediaItemAt(next);
        long remaining = duration - player.getCurrentPosition();
        long length = Math.min(configured, duration / 3);
        if (!player.isPlaying() || current.mediaId.equals(following.mediaId)
                || remaining > length + PREPARE_LEAD_MS || length < 350) {
            discardPreview();
            if (player.isPlaying()) schedule(Math.min(1000, Math.max(100, remaining - length - PREPARE_LEAD_MS)));
            return;
        }
        if (preview != null && (!current.mediaId.equals(outgoing) || !following.mediaId.equals(incoming))) {
            discardPreview();
        }
        if (preview == null) {
            preview = createPreview.get();
            outgoing = current.mediaId;
            incoming = following.mediaId;
            preview.setVolume(0f);
            preview.setMediaItem(following);
            preview.prepare();
        }
        if (preview.getPlayerError() != null) {
            schedule(250);
            return;
        }
        long previewDuration = preview.getDuration();
        if (!preview.getPlayWhenReady() && preview.getPlaybackState() == Player.STATE_READY
                && previewDuration > 0) {
            long window = Math.min(length, previewDuration / 3);
            if (remaining <= window && remaining >= 350) {
                blendWindow = remaining;
                preview.play();
            }
        }
        if (preview.isPlaying() && blendWindow > 0) {
            if (!fading) {
                // Start the envelope once both audio outputs are advancing.
                fading = true;
                blendWindow = Math.max(1, remaining);
            }
            float phase = nativeBlendPhase(1f - (float) remaining / blendWindow);
            levels(appVolume * (float) Math.sqrt(1f - phase), appVolume * (float) Math.sqrt(phase));
        }
        schedule(fading ? 30 : 100);
    }

    private void handBackToPlayer() {
        long now = SystemClock.elapsedRealtime();
        if (preview == null || !preview.isPlaying()) {
            discardPreview();
            schedule(0);
            return;
        }
        if (returnAt == 0 && (now - handoffAt >= HANDOFF_TIMEOUT_MS
                || handoffSeekSent && player.isPlaying()
                    && Math.abs(player.getCurrentPosition() - preview.getCurrentPosition()) < 350)) {
            returnAt = now;
        }
        if (returnAt == 0) {
            schedule(30);
        } else {
            float progress = Math.min(1f, (float) (now - returnAt) / HANDOFF_FADE_MS);
            levels(appVolume * progress, appVolume * (1f - progress));
            if (progress >= 1f) {
                discardPreview();
                schedule(0);
            } else {
                schedule(20);
            }
        }
    }

    private void levels(float main, float overlap) {
        settingLevels = true;
        player.setVolume(main);
        settingLevels = false;
        if (preview != null) preview.setVolume(overlap);
    }

    private void discardPreview() {
        if (preview != null) {
            preview.release();
            preview = null;
            levels(appVolume, 0f);
        }
        outgoing = incoming = null;
        fading = false;
        blendWindow = handoffAt = returnAt = 0;
        handoffSeekSent = false;
    }

    private static native int nativeBlendTime();
    private static native float nativeBlendPhase(float progress);
}
