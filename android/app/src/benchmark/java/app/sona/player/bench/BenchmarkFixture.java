package app.sona.player.bench;

import android.content.Context;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedOutputStream;
import java.io.DataOutputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Locale;

final class BenchmarkFixture {
    private static final String[] ARTWORK = {
            "covers/2Hwp0tA7IAM.jpg", "covers/K8v_DaCcORQ.jpg", "covers/LfgNorryffc.jpg",
            "covers/hJQjWKq7vrc.jpg", "covers/kiUsJJboQNM.jpg", "covers/eH7tI8RiF5s.jpg"
    };
    private static final int OFFLINE_TRACKS = 18;
    private static final int TRACK_SECONDS = 24;
    private static final int SAMPLE_RATE = 48_000;

    private BenchmarkFixture() {}

    static int prepare(Context context, String workload, String backend, String present) throws Exception {
        int tracks = switch (workload) {
            case "stock" -> 0;
            case "realistic" -> 240;
            case "extreme" -> 4800;
            default -> throw new IllegalArgumentException(workload);
        };
        File directory = new File(context.getFilesDir(), "benchmark-fixture");
        File downloads = new File(directory, "downloads");
        Files.createDirectories(downloads.toPath());
        Files.deleteIfExists(new File(directory, "listening-history.jsonl").toPath());
        write(directory, "graphics", backend + "\n" + present);

        JSONArray liked = new JSONArray();
        JSONArray recent = new JSONArray();
        JSONArray playlists = new JSONArray();
        for (int i = 0; i < tracks; i++) {
            JSONObject track = track(i);
            liked.put(track);
            if (i < 100) recent.put(track);
        }
        for (int i = 0; i < tracks / 10; i++) {
            JSONArray songs = new JSONArray();
            for (int j = 0; j < 16; j++) songs.put(liked.get((i * 13 + j) % tracks));
            playlists.put(new JSONObject().put("name", "Playlist " + (i + 1)).put("tracks", songs));
        }
        write(directory, "mobile-library.json", new JSONObject()
                .put("liked", liked).put("recent", recent).put("playlists", playlists)
                .put("playback", new JSONObject().put("volume", 0.08)).toString());

        JSONArray releases = new JSONArray();
        for (int i = 0; i < 20; i++) {
            releases.put(new JSONObject().put("id", "benchmark-release-" + i)
                    .put("title", "New release " + (i + 1)).put("artist", "Artist " + (i + 1))
                    .put("cover", ARTWORK[i % ARTWORK.length]).put("single", i >= 10));
        }
        write(directory, "home-releases.json", new JSONArray()
                .put(System.currentTimeMillis() / 86_400_000L).put(releases).toString());

        for (int i = 0; i < OFFLINE_TRACKS; i++) {
            String id = offlineId(i);
            File audio = new File(downloads, id + ".m4a");
            if (tracks == 0) {
                Files.deleteIfExists(new File(downloads, id + ".json").toPath());
                Files.deleteIfExists(audio.toPath());
            } else {
                if (!audio.isFile() || audio.length() != 44L + TRACK_SECONDS * SAMPLE_RATE * 4) {
                    if (i == 0) writePcm(audio);
                    else Files.copy(new File(downloads, offlineId(0) + ".m4a").toPath(),
                            audio.toPath(), StandardCopyOption.REPLACE_EXISTING);
                }
                write(downloads, id + ".json", liked.getJSONObject(i).toString());
            }
        }
        if (!context.getSharedPreferences("sona-playback", Context.MODE_PRIVATE).edit().clear().commit()) {
            throw new IOException("Could not reset the benchmark playback session");
        }
        return tracks;
    }

    private static JSONObject track(int index) throws Exception {
        String id = index < OFFLINE_TRACKS ? offlineId(index) : "benchmark-track-" + index;
        return new JSONObject().put("id", id)
                .put("title", "Track " + (index + 1) + " · 演奏 · Café")
                .put("artist", "Artist " + (index / 3 + 1))
                .put("album", "Album " + (index / 2 + 1))
                .put("duration", TRACK_SECONDS)
                .put("thumbnail", "benchmark:" + ARTWORK[index % ARTWORK.length]);
    }

    private static String offlineId(int index) {
        return String.format(Locale.ROOT, "bench%06d", index);
    }

    private static void write(File directory, String name, String content) throws IOException {
        Files.write(new File(directory, name).toPath(), content.getBytes(StandardCharsets.UTF_8));
    }

    private static void writePcm(File audio) throws IOException {
        // Media3 sniffs the WAV header in the normal downloaded-track data source.
        int frames = TRACK_SECONDS * SAMPLE_RATE;
        try (DataOutputStream out = new DataOutputStream(
                new BufferedOutputStream(Files.newOutputStream(audio.toPath())))) {
            out.writeBytes("RIFF");
            out.writeInt(Integer.reverseBytes(36 + frames * 4));
            out.writeBytes("WAVEfmt ");
            out.writeInt(Integer.reverseBytes(16));
            out.writeShort(Short.reverseBytes((short) 1));
            out.writeShort(Short.reverseBytes((short) 2));
            out.writeInt(Integer.reverseBytes(SAMPLE_RATE));
            out.writeInt(Integer.reverseBytes(SAMPLE_RATE * 4));
            out.writeShort(Short.reverseBytes((short) 4));
            out.writeShort(Short.reverseBytes((short) 16));
            out.writeBytes("data");
            out.writeInt(Integer.reverseBytes(frames * 4));
            for (int frame = 0; frame < frames; frame++) {
                double phase = frame % SAMPLE_RATE * (2 * Math.PI / SAMPLE_RATE);
                out.writeShort(Short.reverseBytes((short) (1200 * Math.sin(440 * phase))));
                out.writeShort(Short.reverseBytes((short) (1200 * Math.sin(660 * phase))));
            }
        }
    }
}
