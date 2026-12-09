// From GPUI Mobile, revision 5f6afdb570ac2d14f239c8b1e81e483392e9afdd.
// SPDX-License-Identifier: Apache-2.0
package dev.gpui.mobile;

import android.app.Activity;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.hardware.display.DisplayManager;
import android.media.AudioManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.TextWatcher;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.MotionPredictor;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;

/** Android window, touch input, and IME for GPUI's process-lived render thread. */
public class GpuiInputActivity extends Activity implements SurfaceHolder.Callback {
    private static volatile int chromeColor = 0xff13131e;
    private FrameLayout content;
    private InputProxy input;
    private float[] touchPoints = new float[6];
    private MotionPredictor motionPredictor;
    private DisplayManager displayManager;
    private DisplayManager.DisplayListener displayListener;
    private volatile float refreshRateHz = 60.0f;

    @Override protected void onCreate(Bundle state) {
        try {
            String library = getPackageManager().getActivityInfo(getComponentName(),
                    PackageManager.GET_META_DATA).metaData.getString("android.app.lib_name");
            if (library != null) System.loadLibrary(library);
        } catch (PackageManager.NameNotFoundException error) {
            throw new IllegalStateException(error);
        }
        super.onCreate(state);
        setVolumeControlStream(AudioManager.STREAM_MUSIC);
        content = new FrameLayout(this);
        applyChromeColor(chromeColor);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
            getWindow().setNavigationBarContrastEnforced(false);
            // Inset the surface itself so GPUI's viewport and touch coordinates agree.
            content.setOnApplyWindowInsetsListener((view, insets) -> {
                nativeImeHeight(insets.getInsets(WindowInsets.Type.ime()).bottom
                        / getResources().getDisplayMetrics().density);
                Insets edges = insets.getInsets(WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                if (view.getPaddingLeft() != edges.left || view.getPaddingTop() != edges.top
                        || view.getPaddingRight() != edges.right || view.getPaddingBottom() != edges.bottom) {
                    view.setPadding(edges.left, edges.top, edges.right, edges.bottom);
                }
                return WindowInsets.CONSUMED;
            });
        }
        nativeStart(getFilesDir().getAbsolutePath());
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            motionPredictor = new MotionPredictor(this);
        }
        SurfaceView surface = new SurfaceView(this);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            surface.setRequestedFrameRate(View.REQUESTED_FRAME_RATE_CATEGORY_HIGH);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            surface.requestUnbufferedDispatch(InputDevice.SOURCE_CLASS_POINTER);
        }
        surface.getHolder().addCallback(this);
        surface.setOnTouchListener((view, event) -> forwardTouch(view, event));
        content.addView(surface, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(content);
        registerDisplayRefreshListener();
        updateDisplayRefreshRate();
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {}

    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (width > 0 && height > 0) {
            updateDisplayRefreshRate();
            nativeSurface(holder.getSurface(), getResources().getDisplayMetrics().density);
        }
    }

    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        nativeSurfaceDestroyed();
    }

    @Override protected void onResume() {
        super.onResume();
        updateDisplayRefreshRate();
        nativeSetResumed(true);
    }

    @Override protected void onPause() {
        nativeSetResumed(false);
        super.onPause();
    }

    @Override protected void onDestroy() {
        if (displayManager != null && displayListener != null) {
            displayManager.unregisterDisplayListener(displayListener);
            displayListener = null;
        }
        super.onDestroy();
    }

    private void registerDisplayRefreshListener() {
        displayManager = (DisplayManager) getSystemService(Context.DISPLAY_SERVICE);
        if (displayManager == null) return;
        displayListener = new DisplayManager.DisplayListener() {
            @Override public void onDisplayAdded(int displayId) {}
            @Override public void onDisplayRemoved(int displayId) {}
            @Override public void onDisplayChanged(int displayId) {
                updateDisplayRefreshRate();
            }
        };
        displayManager.registerDisplayListener(displayListener, new Handler(Looper.getMainLooper()));
    }

    private void updateDisplayRefreshRate() {
        Display display = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? getDisplay()
                : getWindowManager().getDefaultDisplay();
        if (display == null) return;
        float hz = display.getRefreshRate();
        if (hz >= 24.0f && hz <= 240.0f) {
            refreshRateHz = hz;
            nativeRefreshRate(hz);
        }
    }

    private static long eventAgeNanos(MotionEvent event) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            return Math.max(0L, SystemClock.uptimeNanos() - event.getEventTimeNanos());
        }
        return Math.max(0L, (SystemClock.uptimeMillis() - event.getEventTime()) * 1_000_000L);
    }

    private static long eventAgeNanosHistorical(MotionEvent event, int historyPos) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            return Math.max(0L, SystemClock.uptimeNanos() - event.getHistoricalEventTimeNanos(historyPos));
        }
        return Math.max(0L, (SystemClock.uptimeMillis() - event.getHistoricalEventTime(historyPos)) * 1_000_000L);
    }

    private boolean forwardTouch(View view, MotionEvent event) {
        int action = event.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            // Avoid 15ms Choreographer input batching lag during active drags/flings.
            view.requestUnbufferedDispatch(event);
        }
        if (motionPredictor != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            motionPredictor.record(event);
        }

        int count = event.getPointerCount();
        if (touchPoints.length < count * 3) touchPoints = new float[count * 3];

        boolean handled = true;
        if (action == MotionEvent.ACTION_MOVE) {
            int history = event.getHistorySize();
            for (int h = 0; h < history; h++) {
                for (int i = 0; i < count; i++) {
                    touchPoints[i * 3] = event.getPointerId(i);
                    touchPoints[i * 3 + 1] = event.getHistoricalX(i, h);
                    touchPoints[i * 3 + 2] = event.getHistoricalY(i, h);
                }
                long ageNs = eventAgeNanosHistorical(event, h);
                handled = nativeTouch(action, event.getActionIndex(), count, touchPoints, ageNs, false, 0f, 0f);
                if (!handled) return false;
            }
        }

        for (int i = 0; i < count; i++) {
            touchPoints[i * 3] = event.getPointerId(i);
            touchPoints[i * 3 + 1] = event.getX(i);
            touchPoints[i * 3 + 2] = event.getY(i);
        }
        long ageNs = eventAgeNanos(event);

        boolean hasPrediction = false;
        float predX = 0f;
        float predY = 0f;
        if (action == MotionEvent.ACTION_MOVE
                && count == 1
                && motionPredictor != null
                && Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
                && motionPredictor.isPredictionAvailable(event.getDeviceId(), event.getSource())) {
            // Bound prediction from the hardware sample, even when dispatch was delayed.
            long leadNs = Math.round(500_000_000.0 / refreshRateHz);
            leadNs = Math.max(4_000_000L, Math.min(leadNs, 8_000_000L));
            long targetTimeNs = event.getEventTimeNanos() + leadNs;
            MotionEvent predicted = targetTimeNs > SystemClock.uptimeNanos()
                    ? motionPredictor.predict(targetTimeNs) : null;
            if (predicted != null) {
                try {
                    if (predicted.getPointerCount() > 0) {
                        float x = touchPoints[1];
                        float y = touchPoints[2];
                        float dx = predicted.getX(0) - x;
                        float dy = predicted.getY(0) - y;
                        float limit = 12f * getResources().getDisplayMetrics().density;
                        float distanceSquared = dx * dx + dy * dy;
                        if (Float.isFinite(distanceSquared)) {
                            float scale = distanceSquared > limit * limit
                                    ? limit / (float) Math.sqrt(distanceSquared) : 1f;
                            hasPrediction = true;
                            predX = x + dx * scale;
                            predY = y + dy * scale;
                        }
                    }
                } finally {
                    predicted.recycle();
                }
            }
        }

        return nativeTouch(action, event.getActionIndex(), count, touchPoints, ageNs, hasPrediction, predX, predY)
                && handled;
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        if (super.dispatchKeyEvent(event)) return true;
        if (event.getAction() == KeyEvent.ACTION_MULTIPLE) return false;
        switch (event.getKeyCode()) {
            case KeyEvent.KEYCODE_BACK:
            case KeyEvent.KEYCODE_VOLUME_UP:
            case KeyEvent.KEYCODE_VOLUME_DOWN:
            case KeyEvent.KEYCODE_VOLUME_MUTE:
                // Leave unhandled system keys to Android's window-level fallback.
                return false;
            default:
                nativeKey(event.getKeyCode(), event.getAction(), event.getMetaState());
                return true;
        }
    }

    public void gpuiShowKeyboard(int keyboardType, long session) {
        runOnUiThread(() -> {
            if (input == null) {
                input = new InputProxy();
                input.setAlpha(0f);
                input.setPadding(0, 0, 0, 0);
                content.addView(input, new FrameLayout.LayoutParams(1, 1));
            }
            input.reset(session);
            int type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            switch (keyboardType) {
                case 1: type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS; break;
                case 2: type = InputType.TYPE_CLASS_PHONE; break;
                case 3: type = InputType.TYPE_CLASS_NUMBER; break;
                case 4: type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI; break;
                case 5: type = InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_DECIMAL; break;
            }
            input.setInputType(type);
            input.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI);
            input.requestFocus();
            InputMethodManager imm = (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
            imm.restartInput(input);
            imm.showSoftInput(input, InputMethodManager.SHOW_IMPLICIT);
        });
    }

    public void gpuiHideKeyboard(long session) {
        runOnUiThread(() -> {
            if (input == null) return;
            input.reset(session);
            InputMethodManager imm = (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
            imm.hideSoftInputFromWindow(input.getWindowToken(), 0);
            input.clearFocus();
        });
    }

    public void gpuiSetChromeColor(int color) {
        chromeColor = color;
        runOnUiThread(() -> applyChromeColor(color));
    }

    @SuppressWarnings("deprecation")
    private void applyChromeColor(int color) {
        content.setBackgroundColor(color);
        getWindow().setStatusBarColor(color);
        getWindow().setNavigationBarColor(color);
    }

    public void gpuiResetComposition(long session) {
        runOnUiThread(() -> {
            if (input == null) return;
            input.reset(session);
            ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).restartInput(input);
        });
    }

    private final class InputProxy extends EditText {
        private long session;
        private int depth;
        private boolean marked;

        InputProxy() {
            super(GpuiInputActivity.this);
            addTextChangedListener(new TextWatcher() {
                public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
                public void onTextChanged(CharSequence s, int start, int before, int count) {}
                public void afterTextChanged(Editable text) {
                    // Hardware keyboards edit the widget directly, outside its
                    // InputConnection. IME mutations are batched by depth below.
                    if (depth == 0) { depth++; endEdit(); }
                }
            });
        }

        @Override public boolean onKeyDown(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_DEL && getText().length() == 0 && !marked) {
                nativeIme(session, 3, "", 1, 0);
                return true;
            }
            return super.onKeyDown(code, event);
        }

        void reset(long nextSession) {
            depth++;
            getText().clear();
            marked = false;
            session = nextSession;
            depth = 0;
        }

        private void endEdit() {
            if (--depth != 0) return;
            Editable text = getText();
            boolean composing = BaseInputConnection.getComposingSpanStart(text) >= 0;
            if (composing || marked || text.length() > 0) {
                nativeIme(session, composing ? 0 : 1, text.toString(),
                        Math.max(0, Selection.getSelectionStart(text)),
                        Math.max(0, Selection.getSelectionEnd(text)));
                marked = composing;
                if (!composing) {
                    depth++;
                    text.clear();
                    depth--;
                }
            }
        }

        @Override public boolean onKeyPreIme(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
                nativeIme(session, 4, "", 0, 0);
            }
            return super.onKeyPreIme(code, event);
        }

        @Override public InputConnection onCreateInputConnection(EditorInfo info) {
            InputConnection connection = super.onCreateInputConnection(info);
            if (connection == null) return null;
            final long connectionSession = session;
            return new InputConnectionWrapper(connection, false) {
                @Override public boolean beginBatchEdit() {
                    if (connectionSession != session) return false;
                    depth++;
                    return super.beginBatchEdit();
                }
                @Override public boolean endBatchEdit() {
                    if (connectionSession != session) return false;
                    boolean result = super.endBatchEdit();
                    if (depth > 0) endEdit();
                    return result;
                }
                @Override public boolean setComposingText(CharSequence text, int cursor) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setComposingText(text, cursor); }
                    finally { endEdit(); }
                }
                @Override public boolean setComposingRegion(int start, int end) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setComposingRegion(start, end); }
                    finally { endEdit(); }
                }
                @Override public boolean finishComposingText() {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.finishComposingText(); }
                    finally { endEdit(); }
                }
                @Override public boolean commitText(CharSequence text, int cursor) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.commitText(text, cursor); }
                    finally { endEdit(); }
                }
                @Override public boolean setSelection(int start, int end) {
                    if (connectionSession != session) return false;
                    depth++;
                    try { return super.setSelection(start, end); }
                    finally { endEdit(); }
                }
                @Override public boolean deleteSurroundingText(int before, int after) {
                    if (connectionSession != session) return false;
                    if (getText().length() == 0 && !marked) {
                        nativeIme(session, 2, "", before, after);
                        return true;
                    }
                    depth++;
                    try { return super.deleteSurroundingText(before, after); }
                    finally { endEdit(); }
                }
                @Override public boolean deleteSurroundingTextInCodePoints(int before, int after) {
                    if (connectionSession != session) return false;
                    if (getText().length() == 0 && !marked) {
                        nativeIme(session, 3, "", before, after);
                        return true;
                    }
                    depth++;
                    try { return super.deleteSurroundingTextInCodePoints(before, after); }
                    finally { endEdit(); }
                }
                @Override public boolean sendKeyEvent(KeyEvent event) {
                    if (connectionSession != session) return false;
                    if (event.getKeyCode() == KeyEvent.KEYCODE_DEL) {
                        if (event.getAction() == KeyEvent.ACTION_DOWN) deleteSurroundingText(1, 0);
                        return true;
                    }
                    if (event.getKeyCode() == KeyEvent.KEYCODE_ENTER) {
                        if (event.getAction() == KeyEvent.ACTION_DOWN) commitText("\n", 1);
                        return true;
                    }
                    return super.sendKeyEvent(event);
                }
                @Override public boolean performEditorAction(int action) {
                    if (connectionSession != session) return false;
                    if (action == EditorInfo.IME_ACTION_DONE) {
                        finishComposingText();
                        nativeIme(session, 4, "", 0, 0);
                        return true;
                    }
                    return commitText("\n", 1);
                }
            };
        }
    }

    private native void nativeStart(String filesDirectory);
    private static native void nativeSurface(Surface surface, float scale);
    private static native void nativeSurfaceDestroyed();
    private static native void nativeSetResumed(boolean resumed);
    private static native void nativeRefreshRate(float refreshHz);
    private static native void nativeImeHeight(float height);
    private static native boolean nativeTouch(
            int action,
            int index,
            int count,
            float[] pointers,
            long ageNs,
            boolean hasPrediction,
            float predX,
            float predY);
    private static native void nativeKey(int code, int action, int metaState);
    private static native void nativeIme(long session, int kind, String text, int start, int end);
}
