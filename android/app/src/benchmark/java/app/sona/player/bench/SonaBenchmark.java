package app.sona.player.bench;

import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.graphics.Bitmap;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.SystemClock;
import android.os.Trace;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.PixelCopy;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;

public final class SonaBenchmark extends Instrumentation {
    private static final String ACTIVITY = "app.sona.player.SonaActivity";
    private static final String[] TABS = {"home", "search", "library", "profile"};
    private static final String[] TAB_IDS = {"Home", "Search", "Library", "Profile"};
    private static final int TIMEOUT_MS = 10_000;
    private static final int SETTLE_MS = 320;
    private static final int SCROLL_SAMPLES = 72;
    private static final int SCROLL_DURATION_MS = 600;
    private static final int STATE_AT = 0;
    private static final int TAB = 1;
    private static final int PAGE = 2;
    private static final int SCROLL_Y = 3;
    private static final int QUERY = 4;
    private static final int FILTER = 5;
    private static final int MENU = 6;
    private static final int PLAYING = 7;
    private static final int POSITION = 8;
    private static final int QUEUE = 9;
    private static final int RAIL_X = 10;
    private static final int LIKED = 11;
    private static final int EQ = 12;
    private static final int INDEX = 14;

    private final long[] state = new long[15];
    private final float[] target = new float[4];
    private volatile Activity activity;
    private UiAutomation automation;
    private SurfaceView surface;
    private float maxRefreshHz;
    private float density;
    private long dispatchNanos;
    private boolean handled;
    private boolean requestMaxRefresh;
    private boolean focused;
    private Bundle options;
    private int fixtureTracks;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        options = arguments == null ? Bundle.EMPTY : arguments;
        requestMaxRefresh = arguments == null || !"current".equals(arguments.getString("refresh"));
        start();
    }

    @Override public void callActivityOnCreate(Activity target, Bundle savedState) {
        boolean isSona = target.getClass().getName().equals(ACTIVITY);
        if (isSona) {
            target.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
                target.setTurnScreenOn(true);
                target.setShowWhenLocked(true);
            } else {
                target.getWindow().addFlags(WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON
                        | WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED);
            }
        }
        super.callActivityOnCreate(target, savedState);
        if (isSona) activity = target;
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int code = Activity.RESULT_CANCELED;
        try {
            runScenarios();
            code = Activity.RESULT_OK;
        } catch (Exception | AssertionError failure) {
            StringWriter stack = new StringWriter();
            failure.printStackTrace(new PrintWriter(stack));
            result.putString("stream", stack.toString());
        } finally {
            finish(code, result);
        }
    }

    private void runScenarios() throws Exception {
        fixtureTracks = BenchmarkFixture.prepare(getTargetContext(), options.getString("workload", "stock"),
                options.getString("backend", "auto"), options.getString("present", "auto"));
        String suite = options.getString("suite", "core");
        boolean full = "full".equals(suite);
        automation = getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
        if (automation == null) throw new AssertionError("Android did not connect UiAutomation");
        Trace.beginSection("Sona startup");
        long start = System.nanoTime();
        // HyperOS blocks the test process from launching its own background Activity.
        // A shell launch follows the normal Activity lifecycle without changing app permissions.
        String component = getTargetContext().getPackageName() + "/" + ACTIVITY;
        try (BufferedReader output = new BufferedReader(new InputStreamReader(
                new ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(
                        "am start -W -a android.intent.action.MAIN -n " + component)),
                StandardCharsets.UTF_8))) {
            StringBuilder outputText = new StringBuilder();
            for (String line; (line = output.readLine()) != null;) outputText.append(line).append('\n');
            String launch = outputText.toString();
            if (!launch.contains("Status: ok")) throw new AssertionError(launch);
            Bundle launchStatus = new Bundle();
            launchStatus.putString("launch", launch.replace('\n', ' ').trim());
            sendStatus(1, launchStatus);
        }
        await("Sona Activity to start", () -> activity != null);
        runOnMainSync(() -> {
            surface = findSurface(activity.getWindow().getDecorView());
            density = activity.getResources().getDisplayMetrics().density;
            Display display = display();
            Display.Mode best = display.getMode();
            for (Display.Mode mode : display.getSupportedModes()) {
                if (mode.getPhysicalWidth() == best.getPhysicalWidth()
                        && mode.getPhysicalHeight() == best.getPhysicalHeight()
                        && mode.getRefreshRate() > best.getRefreshRate()) {
                    best = mode;
                }
            }
            maxRefreshHz = best.getRefreshRate();
            if (requestMaxRefresh) {
                WindowManager.LayoutParams params = activity.getWindow().getAttributes();
                params.preferredDisplayModeId = best.getModeId();
                activity.getWindow().setAttributes(params);
            }
        });
        await("a focused GPUI surface", () -> {
            runOnMainSync(() -> focused = activity.hasWindowFocus()
                    && surface != null && surface.getHolder().getSurface().isValid()
                    && surface.getHeight() > 0);
            return focused;
        });
        long rendered = awaitState("initial Home with benchmark library",
                () -> state[TAB] == 0 && state[PAGE] == 0 && state[LIKED] == fixtureTracks);
        SystemClock.sleep(900);
        sample("startup", start, System.nanoTime(), rendered, 0, 0);
        Trace.endSection();

        if ("library".equals(suite) || "playback".equals(suite)) {
            switchTab(2);
            if ("library".equals(suite)) library(false);
            else {
                open("downloads-open", "Downloads", -1, "Downloads");
                playback();
            }
            return;
        }

        SystemClock.sleep(SETTLE_MS);
        scroll("home-scroll-cold", SCROLL_Y, false, false);
        resetHome();
        scroll("home-scroll-warm", SCROLL_Y, false, false);
        resetHome();
        open("liked-open", "home-liked", -1, "Liked Songs");
        if (full && fixtureTracks != 0) {
            scroll("liked-scroll", SCROLL_Y, false, false);
            click("track-menu-open", "track-menu", visibleTrackMenu(), () -> state[MENU] == 1);
            back("track-menu-close", "Liked Songs");
        }
        back("liked-back", "");
        open("settings-open", "appearance", -1, "Settings");
        if (full) settings();
        back("settings-back", "");

        switchTab(1);
        editSearch();
        if (full) {
            open("daily-mixes-open", "Daily Mixes", -1, "Daily Mixes");
            back("daily-mixes-back", "");
            open("radio-open", "Discovery Radio", -1, "Discovery Radio");
            back("radio-back", "");
        }
        switchTab(2);
        if (full) library(true);
        switchTab(3);
        if (full) profile();
        switchTab(0);
        if (full) home();

        SystemClock.sleep(SETTLE_MS);
        start = System.nanoTime();
        SystemClock.sleep(700);
        sample("idle", start, System.nanoTime(), 0, 0, 0);
    }

    private void scroll(String name, int axis, boolean reverse, boolean fling) throws Exception {
        float[] bounds = surfaceBounds();
        float x = bounds[0] + bounds[2] * 0.50f;
        float y = bounds[1] + bounds[3] * (reverse ? 0.30f : 0.76f);
        swipe(name, x, y, x, y + bounds[3] * (reverse ? 0.46f : -0.46f), axis, fling);
    }

    private void swipe(String name, float x, float y, float toX, float toY, int axis, boolean fling)
            throws Exception {
        Trace.beginSection("Sona " + name);
        readState(state);
        long initial = axis >= 0 ? state[axis] : 0;
        int moves = fling ? 16 : SCROLL_SAMPLES;
        int duration = fling ? 120 : SCROLL_DURATION_MS;
        long down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, x, y);
        long drag = SystemClock.uptimeMillis();
        long start = System.nanoTime();
        long maxLate = 0;
        for (int step = 1; step <= moves; step++) {
            long due = drag + duration * step / moves;
            SystemClock.sleep(Math.max(0, due - SystemClock.uptimeMillis()));
            float t = (float) step / moves;
            touch(down, MotionEvent.ACTION_MOVE, x + (toX - x) * t, y + (toY - y) * t);
            maxLate = Math.max(maxLate, dispatchNanos - due * 1_000_000L);
        }
        touch(down, MotionEvent.ACTION_UP, toX, toY);
        long end = dispatchNanos;
        if (axis >= 0) awaitState(name + " to move", () -> Math.abs(state[axis] - initial) > 8000);
        SystemClock.sleep(fling ? 460 : 140);
        sample(name, start, fling ? System.nanoTime() : end, 0, moves, maxLate, axis >= 0);
        Trace.endSection();
        SystemClock.sleep(SETTLE_MS);
    }

    private void resetHome() {
        tapTab(0);
        awaitState("Home scroll to top", () -> Math.abs(state[SCROLL_Y]) <= 250);
        SystemClock.sleep(SETTLE_MS);
    }

    private void switchTab(int tab) throws Exception {
        String name = "tab-" + TABS[tab];
        Trace.beginSection("Sona " + name);
        long released = tapTab(tab);
        long rendered = awaitState(name, () -> state[STATE_AT] >= released
                && state[TAB] == tab && state[PAGE] == 0);
        SystemClock.sleep(SETTLE_MS);
        sample(name, released, System.nanoTime(), rendered, 0, 0);
        Trace.endSection();
    }

    private void open(String name, String id, int index, String page) throws Exception {
        click(name, id, index, () -> state[PAGE] == page.hashCode());
    }

    private void click(String name, String id, int index, BooleanSupplier predicate) throws Exception {
        float[] bounds = find(id, index);
        Trace.beginSection("Sona " + name);
        long released = tap(bounds[0] + bounds[2] / 2, bounds[1] + bounds[3] / 2);
        long rendered = awaitState(name, () -> state[STATE_AT] >= released && predicate.getAsBoolean());
        SystemClock.sleep(SETTLE_MS);
        sample(name, released, System.nanoTime(), rendered, 0, 0);
        Trace.endSection();
    }

    private void back(String name, String page) throws Exception {
        Trace.beginSection("Sona " + name);
        long released = backKey();
        long rendered = awaitState(name, () -> state[STATE_AT] >= released && state[MENU] == 0
                && state[PAGE] == page.hashCode());
        SystemClock.sleep(SETTLE_MS);
        sample(name, released, System.nanoTime(), rendered, 0, 0);
        Trace.endSection();
    }

    private long backKey() {
        long down = SystemClock.uptimeMillis();
        if (!automation.injectInputEvent(new KeyEvent(down, down, KeyEvent.ACTION_DOWN,
                KeyEvent.KEYCODE_BACK, 0), false)) {
            throw new AssertionError("Android rejected Back down");
        }
        long start = System.nanoTime();
        if (!automation.injectInputEvent(new KeyEvent(down, SystemClock.uptimeMillis(),
                KeyEvent.ACTION_UP, KeyEvent.KEYCODE_BACK, 0), false)) {
            throw new AssertionError("Android rejected Back up");
        }
        return start;
    }

    private float[] find(String id, int index) {
        float[] bounds = findIfVisible(id, index);
        if (bounds == null) throw new AssertionError("Element " + id + " " + index + " is offscreen");
        return bounds;
    }

    private float[] findIfVisible(String id, int index) {
        findTarget(id, index);
        await("bounds of " + id + " " + index, () -> readTarget(target) != 0);
        if (readTarget(target) < 0) return null;
        float[] surface = surfaceBounds();
        return new float[] {surface[0] + target[0] * density, surface[1] + target[1] * density,
                target[2] * density, target[3] * density};
    }

    private int visibleTrackMenu() {
        readState(state);
        int first = Math.max(0, (int) (-state[SCROLL_Y] / 62000));
        for (int index = first; index < first + 12; index++) {
            float[] bounds = findIfVisible("track-menu", index);
            if (bounds != null && bounds[3] >= 22 * density) return index;
        }
        throw new AssertionError("No visible track menu");
    }

    private void settings() throws Exception {
        open("audio-open", "audio-settings", -1, "Audio & EQ");
        scroll("audio-scroll", SCROLL_Y, false, false);
        scroll("audio-return", SCROLL_Y, true, false);
        reveal("Enable EQ", -1);
        click("eq-toggle", "Enable EQ", -1, () -> state[EQ] == 1);
        back("audio-back", "Settings");
        open("appearance-open", "Appearance", -1, "Appearance");
        scroll("appearance-gesture", -1, false, false);
        back("appearance-back", "Settings");
        open("theater-settings-open", "Lyrics Theater", -1, "Lyrics Theater");
        scroll("theater-settings-gesture", -1, false, false);
        back("theater-settings-back", "Settings");
        open("sync-open", "Sync devices", -1, "Sync devices");
        back("sync-back", "Settings");
        open("friends-open", "Friends", -1, "Friends");
        back("friends-back", "Settings");
    }

    private void reveal(String id, int index) throws Exception {
        float[] bounds = surfaceBounds();
        float x = bounds[0] + bounds[2] * 0.53f;
        float y = bounds[1] + bounds[3] * 0.63f;
        for (int attempt = 0; attempt < 4; attempt++) {
            if (findIfVisible(id, index) != null) return;
            swipe("reveal-" + id.toLowerCase(java.util.Locale.ROOT).replace(' ', '-'),
                    x, y, x, y - bounds[3] * 0.22f, -1, false);
        }
        find(id, index);
    }

    private void library(boolean withPlayback) throws Exception {
        open("albums-open", "Albums", -1, "Albums");
        if (fixtureTracks != 0) scroll("albums-scroll", SCROLL_Y, false, false);
        back("albums-back", "");
        open("artists-open", "Artists", -1, "Artists");
        if (fixtureTracks != 0) scroll("artists-scroll", SCROLL_Y, false, false);
        back("artists-back", "");
        if (fixtureTracks != 0) {
            scroll("library-scroll", SCROLL_Y, false, false);
            tapTab(2);
            awaitState("Library to return to top", () -> Math.abs(state[SCROLL_Y]) <= 250);
            SystemClock.sleep(SETTLE_MS);
            reveal("playlist", 0);
            open("playlist-open", "playlist", 0, "Playlist");
            scroll("playlist-scroll", SCROLL_Y, false, false);
            back("playlist-back", "");
            tapTab(2);
            awaitState("Library to return to its shortcuts", () -> Math.abs(state[SCROLL_Y]) <= 250);
            SystemClock.sleep(SETTLE_MS);
        }
        open("downloads-open", "Downloads", -1, "Downloads");
        if (withPlayback && fixtureTracks != 0) playback();
        back("downloads-back", "");
    }

    private void playback() throws Exception {
        click("offline-play", "play-list", -1, () -> state[PLAYING] == 1 && state[QUEUE] >= 2);
        open("player-open", "open-player", -1, "Now playing");
        open("queue-open", "open-queue", -1, "Queue");
        scroll("queue-scroll", SCROLL_Y, false, false);
        back("queue-back", "Now playing");
        open("lyrics-open", "open-lyrics", -1, "Lyrics Theater");
        back("lyrics-back", "Now playing");
        float[] scrub = find("now-playing-scrub", -1);
        Trace.beginSection("Sona player-seek");
        long start = tap(scrub[0] + scrub[2] * 0.75f, scrub[1] + scrub[3] * 0.5f);
        long rendered = awaitState("offline track to seek",
                () -> state[STATE_AT] >= start && state[POSITION] >= 16_000);
        SystemClock.sleep(SETTLE_MS);
        sample("player-seek", start, System.nanoTime(), rendered, 0, 0);
        Trace.endSection();
        click("track-next", "next", -1, () -> state[PLAYING] == 1 && state[INDEX] == 1);
        float[] close = find("close-player", -1);
        float[] bounds = surfaceBounds();
        float x = bounds[0] + bounds[2] * 0.5f;
        float y = close[1] + close[3] * 0.5f + 80f * density;
        swipe("player-swipe-dismiss", x, y, x, y + bounds[3] * 0.36f, -1, true);
        awaitState("Swipe to dismiss Now Playing", () -> state[PAGE] == "Downloads".hashCode());
        click("offline-pause", "mini-toggle", -1, () -> state[PLAYING] == 0);
    }

    private void profile() throws Exception {
        scroll("profile-scroll", SCROLL_Y, false, false);
        tapTab(3);
        awaitState("Profile to return to top", () -> Math.abs(state[SCROLL_Y]) <= 250);
        SystemClock.sleep(SETTLE_MS);
        open("notifications-open", "inbox", -1, "Notifications");
        back("notifications-back", "");
    }

    private void home() throws Exception {
        click("home-playlists-filter", "Playlists", -1, () -> state[FILTER] == 1);
        click("home-releases-filter", "Releases", -1, () -> state[FILTER] == 2);
        float[] rail = find("home-albums", -1);
        float x = rail[0] + rail[2] * 0.80f;
        float y = rail[1] + rail[3] * 0.45f;
        swipe("home-rail-scroll", x, y, rail[0] + rail[2] * 0.24f, y, RAIL_X, false);
        click("home-all-filter", "All", -1, () -> state[FILTER] == 0);
        scroll("home-fling", SCROLL_Y, false, true);
        resetHome();
    }

    private void editSearch() throws Exception {
        Trace.beginSection("Sona search-edit");
        float[] bounds = surfaceBounds();
        tap(bounds[0] + 80 * density, bounds[1] + 90 * density);
        await("the search input to focus", () -> {
            runOnMainSync(() -> focused = activity.getCurrentFocus() instanceof EditText);
            return focused;
        });
        String query = "\u00e9";
        long start = editText(query);
        long rendered = awaitState("the IME commit", () -> state[QUERY] == query.hashCode());
        SystemClock.sleep(SETTLE_MS);
        sample("search-edit", start, System.nanoTime(), rendered, 0, 0);
        editText("");
        awaitState("the IME deletion", () -> state[QUERY] == 0);
        if (keyboardVisible()) {
            runOnMainSync(() -> {
                View focus = activity.getCurrentFocus();
                if (focus != null) {
                    activity.getSystemService(InputMethodManager.class)
                            .hideSoftInputFromWindow(focus.getWindowToken(), 0);
                }
            });
            await("the keyboard to hide", () -> !keyboardVisible());
        }
        Trace.endSection();
        SystemClock.sleep(SETTLE_MS);
    }

    private boolean keyboardVisible() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false;
        boolean[] visible = new boolean[1];
        runOnMainSync(() -> {
            WindowInsets insets = activity.getWindow().getDecorView().getRootWindowInsets();
            visible[0] = insets != null && insets.isVisible(WindowInsets.Type.ime());
        });
        return visible[0];
    }

    private long editText(String text) {
        runOnMainSync(() -> {
            View focus = activity.getCurrentFocus();
            InputConnection connection = focus instanceof EditText
                    ? focus.onCreateInputConnection(new EditorInfo()) : null;
            dispatchNanos = System.nanoTime();
            handled = connection != null && (text.isEmpty()
                    ? connection.deleteSurroundingText(1, 0) : connection.commitText(text, 1));
        });
        if (!handled) throw new AssertionError("Search rejected the InputConnection edit");
        return dispatchNanos;
    }

    private long tapTab(int tab) {
        float[] bounds = find(TAB_IDS[tab], -1);
        return tap(bounds[0] + bounds[2] / 2, bounds[1] + bounds[3] / 2);
    }

    private long tap(float x, float y) {
        long down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, x, y);
        SystemClock.sleep(18);
        touch(down, MotionEvent.ACTION_UP, x, y);
        return dispatchNanos;
    }

    private void touch(long downTime, int action, float x, float y) {
        MotionEvent event = MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), action, x, y, 0);
        event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        try {
            dispatchNanos = System.nanoTime();
            if (!automation.injectInputEvent(event, false)) {
                throw new AssertionError("Android rejected touch " + action + " at " + x + ", " + y);
            }
        } finally {
            event.recycle();
        }
    }

    private float[] surfaceBounds() {
        float[] bounds = new float[4];
        runOnMainSync(() -> {
            focused = activity.hasWindowFocus() && surface.getHolder().getSurface().isValid();
            int[] position = new int[2];
            surface.getLocationOnScreen(position);
            bounds[0] = position[0];
            bounds[1] = position[1];
            bounds[2] = surface.getWidth();
            bounds[3] = surface.getHeight();
        });
        if (!focused) throw new AssertionError("Sona lost its foreground surface before input");
        return bounds;
    }

    private Display display() {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? activity.getDisplay() : activity.getWindowManager().getDefaultDisplay();
    }

    private void sample(String name, long start, long end, long rendered, int events, long late)
            throws Exception {
        sample(name, start, end, rendered, events, late, false);
    }

    private void sample(String name, long start, long end, long rendered, int events, long late,
            boolean expectScroll) throws Exception {
        float[] refreshHz = new float[1];
        runOnMainSync(() -> {
            focused = activity.hasWindowFocus() && surface.getHolder().getSurface().isValid();
            refreshHz[0] = display().getRefreshRate();
        });
        if (!focused) throw new AssertionError("Sona lost its foreground surface during " + name);
        Bundle status = new Bundle();
        status.putString("sample", new JSONObject()
                .put("name", name).put("start_ns", start).put("end_ns", end)
                .put("state_ns", rendered).put("moves", events).put("max_dispatch_delay_ns", late)
                .put("expect_scroll", expectScroll)
                .put("display_hz", refreshHz[0]).put("max_display_hz", maxRefreshHz)
                .put("process", Process.myPid()).toString());
        sendStatus(1, status);
        if ("true".equals(options.getString("screenshots")) && events == 0 && rendered >= start) {
            SystemClock.sleep(900);
            screenshot(name);
        }
    }

    private void screenshot(String name) throws Exception {
        File directory = getTargetContext().getExternalFilesDir("benchmark");
        if (directory == null) throw new AssertionError("Benchmark screenshot storage is unavailable");
        String fileName = name + ".png";
        Bitmap bitmap = Bitmap.createBitmap(surface.getWidth(), surface.getHeight(), Bitmap.Config.ARGB_8888);
        try {
            int code = PixelCopy.ERROR_SOURCE_NO_DATA;
            long deadline = SystemClock.uptimeMillis() + 3000;
            while (code == PixelCopy.ERROR_SOURCE_NO_DATA && SystemClock.uptimeMillis() < deadline) {
                CountDownLatch copied = new CountDownLatch(1);
                int[] status = new int[1];
                PixelCopy.request(surface, bitmap, result -> {
                    status[0] = result;
                    copied.countDown();
                }, new Handler(Looper.getMainLooper()));
                if (!copied.await(2, TimeUnit.SECONDS)) throw new AssertionError("PixelCopy timed out");
                code = status[0];
                if (code == PixelCopy.ERROR_SOURCE_NO_DATA) SystemClock.sleep(50);
            }
            if (code != PixelCopy.SUCCESS) throw new AssertionError("PixelCopy failed for " + name + ": " + code);
            try (FileOutputStream stream = new FileOutputStream(new File(directory, fileName))) {
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, stream)) {
                    throw new AssertionError("Could not encode " + fileName);
                }
            }
        } finally {
            bitmap.recycle();
        }
        Bundle result = new Bundle();
        result.putString("screenshot", fileName);
        sendStatus(1, result);
    }

    private long awaitState(String description, BooleanSupplier predicate) {
        await(description, () -> {
            readState(state);
            return state[STATE_AT] > 0 && predicate.getAsBoolean();
        });
        return state[STATE_AT];
    }

    private void await(String description, BooleanSupplier predicate) {
        long deadline = SystemClock.uptimeMillis() + TIMEOUT_MS;
        while (!predicate.getAsBoolean()) {
            if (SystemClock.uptimeMillis() >= deadline) {
                throw new AssertionError("Timed out waiting for " + description
                        + ", state " + Arrays.toString(state));
            }
            SystemClock.sleep(5);
        }
    }

    private static SurfaceView findSurface(View view) {
        if (view instanceof SurfaceView found) return found;
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                SurfaceView found = findSurface(group.getChildAt(i));
                if (found != null) return found;
            }
        }
        return null;
    }

    private static native void readState(long[] output);
    private static native void findTarget(String name, long index);
    private static native int readTarget(float[] output);
}
