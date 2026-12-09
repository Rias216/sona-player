package app.sona.player;

import android.content.Context;
import android.media.AudioFormat;
import android.media.MediaCodec;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.net.Uri;
import android.os.SystemClock;

import org.json.JSONObject;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.Collections;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicLong;

final class WaveformSampler {
    private static final long MAX_DURATION_US = 20 * 60 * 1_000_000L;
    private static final ExecutorService worker = Executors.newSingleThreadExecutor();
    private static final AtomicLong current = new AtomicLong();

    static void request(Context context, String id, long generation) {
        current.set(generation);
        if (id.isEmpty()) return;
        worker.execute(() -> {
            long lease = 0;
            boolean complete = false;
            try {
                if (current.get() != generation) return;
                JSONObject source = new JSONObject(PlaybackService.nativeResolve(context.getFilesDir().getAbsolutePath(), id));
                lease = source.optLong("token");
                if (current.get() == generation && "audio/mp4".equals(source.optString("mime"))) {
                    complete = decode(context, Uri.parse(source.getString("uri")), generation);
                }
            } catch (Exception error) {
                android.util.Log.d("Sona", "Could not read the song waveform", error);
            } finally {
                PlaybackService.nativeRelease(lease);
                nativeFinish(generation, complete && current.get() == generation);
            }
        });
    }

    private static boolean decode(Context context, Uri uri, long generation) throws IOException {
        MediaExtractor extractor = new MediaExtractor();
        MediaCodec decoder = null;
        try {
            extractor.setDataSource(context, uri, Collections.emptyMap());
            MediaFormat format = null;
            for (int i = 0; i < extractor.getTrackCount(); i++) {
                MediaFormat candidate = extractor.getTrackFormat(i);
                String type = candidate.getString(MediaFormat.KEY_MIME);
                if (type != null && type.startsWith("audio/")) {
                    extractor.selectTrack(i);
                    format = candidate;
                    break;
                }
            }
            if (format == null || format.getLong(MediaFormat.KEY_DURATION) > MAX_DURATION_US) return false;
            format.setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT);
            decoder = MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME));
            decoder.configure(format, null, null, 0);
            decoder.start();
            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            boolean inputEnded = false;
            int hz = format.getInteger(MediaFormat.KEY_SAMPLE_RATE);
            int channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT);
            long deadline = SystemClock.elapsedRealtime() + 18_000L;
            while (current.get() == generation && SystemClock.elapsedRealtime() < deadline) {
                if (!inputEnded) {
                    int slot = decoder.dequeueInputBuffer(4_000);
                    if (slot >= 0) {
                        ByteBuffer input = decoder.getInputBuffer(slot);
                        if (input == null) return false;
                        input.clear();
                        int count = extractor.readSampleData(input, 0);
                        inputEnded = count < 0;
                        decoder.queueInputBuffer(slot, 0, Math.max(0, count),
                                Math.max(0, extractor.getSampleTime()),
                                inputEnded ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                        if (!inputEnded) extractor.advance();
                    }
                }
                int slot = decoder.dequeueOutputBuffer(info, 4_000);
                if (slot == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    MediaFormat output = decoder.getOutputFormat();
                    hz = output.getInteger(MediaFormat.KEY_SAMPLE_RATE);
                    channels = output.getInteger(MediaFormat.KEY_CHANNEL_COUNT);
                    if (output.containsKey(MediaFormat.KEY_PCM_ENCODING)
                            && output.getInteger(MediaFormat.KEY_PCM_ENCODING) != AudioFormat.ENCODING_PCM_16BIT) return false;
                } else if (slot >= 0) {
                    ByteBuffer output = decoder.getOutputBuffer(slot);
                    boolean ended = (info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                    if (output != null && info.size > 0) {
                        nativeSamples(generation, output, info.offset, info.size, hz, channels);
                    }
                    decoder.releaseOutputBuffer(slot, false);
                    if (ended) return true;
                }
            }
            return false;
        } finally {
            if (decoder != null) decoder.release();
            extractor.release();
        }
    }

    private static native void nativeSamples(long generation, ByteBuffer samples,
                                             int offset, int length, int hz, int channels);
    private static native void nativeFinish(long generation, boolean complete);
}
