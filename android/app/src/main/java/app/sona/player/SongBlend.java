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
    private final ExoPlayer player;
    private final Supplier<ExoPlayer> createPreview;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable tick = this::step;
    private ExoPlayer preview;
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
        nativeTransition(reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO,
                item == null ? "" : item.mediaId, preview != null && preview.isPlaying());
        schedule(0);
    }

    @Override public void onPositionDiscontinuity(Player.PositionInfo before, Player.PositionInfo after, int reason) {
        if (reason == Player.DISCONTINUITY_REASON_SEEK) {
            nativeSeek();
            schedule(0);
        }
    }

    void release() {
        handler.removeCallbacksAndMessages(null);
        player.removeListener(this);
        nativeTransition(false, "", false);
        discardPreview();
    }

    private void schedule(long delay) {
        handler.removeCallbacks(tick);
        handler.postDelayed(tick, delay);
    }

    private void step() {
        int next = player.getNextMediaItemIndex();
        MediaItem current = player.getCurrentMediaItem();
        int delay = nativeStep(SystemClock.elapsedRealtime(), player.getCurrentPosition(),
                player.getDuration(), player.isPlaying(), player.getPlayWhenReady() && player.getPlayerError() == null,
                current == null ? "" : current.mediaId,
                next < 0 || player.getRepeatMode() == Player.REPEAT_MODE_ONE ? "" : player.getMediaItemAt(next).mediaId,
                preview != null && preview.isPlaying(),
                preview != null && !preview.getPlayWhenReady() && preview.getPlaybackState() == Player.STATE_READY,
                preview == null ? 0 : preview.getDuration(),
                preview == null ? 0 : preview.getCurrentPosition(), appVolume);
        if (delay >= 0) schedule(delay);
    }

    private void preparePreview() {
        preview = createPreview.get();
        preview.setVolume(0f);
        preview.setMediaItem(player.getMediaItemAt(player.getNextMediaItemIndex()));
        preview.prepare();
    }

    private void startPreview() { preview.play(); }
    private void alignPlayback() { player.seekTo(preview.getCurrentPosition()); }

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
    }

    private static native void nativeTransition(boolean auto, String id, boolean overlapping);
    private static native void nativeSeek();
    private native int nativeStep(long now, long position, long duration, boolean playing, boolean wantsPlay,
                                  String current, String next, boolean overlapping, boolean ready,
                                  long previewDuration, long previewPosition, float volume);
}
