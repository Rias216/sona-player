package app.sona.player;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Canvas;
import android.graphics.ImageFormat;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffXfermode;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.graphics.drawable.GradientDrawable;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Size;
import android.util.TypedValue;
import android.view.Display;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

public final class QrScannerActivity extends Activity {
    static final String EXTRA_CODE = "sona.qr.code";
    static final String EXTRA_ERROR = "sona.qr.error";

    private static final String DEFAULT_HINT = "Point your camera at the QR code in Sona on your PC";

    private final AtomicBoolean decoding = new AtomicBoolean(false);
    private final AtomicBoolean finished = new AtomicBoolean(false);
    private final ExecutorService decoder = Executors.newSingleThreadExecutor();
    private final Object cameraLock = new Object();

    private FrameLayout root;
    private TextureView previewView;
    private TextView hintView;
    private Button torchButton;

    private HandlerThread cameraThread;
    private Handler cameraHandler;
    private CameraDevice cameraDevice;
    private CameraCaptureSession captureSession;
    private CaptureRequest.Builder previewRequest;
    private ImageReader imageReader;
    private Surface previewSurface;

    private String cameraId;
    private int sensorOrientation = 90;
    private boolean hasFlash;
    private boolean torchOn;
    private boolean continuousFocus;
    private Size previewSize = new Size(1280, 720);
    private Size analysisSize = new Size(960, 720);
    private byte[] yBuffer;
    private long nonSonaNoticeUntil;

    @Override protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            finishWithError("Camera permission is needed to scan QR codes.");
            return;
        }
        buildUi();
        selectCamera();
    }

    private void buildUi() {
        root = new FrameLayout(this);
        root.setBackgroundColor(0xFF0D0B12);

        previewView = new TextureView(this);
        previewView.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override public void onSurfaceTextureAvailable(SurfaceTexture surface, int width, int height) {
                configureTransform(width, height);
                openCameraIfReady();
            }

            @Override public void onSurfaceTextureSizeChanged(SurfaceTexture surface, int width, int height) {
                configureTransform(width, height);
            }

            @Override public boolean onSurfaceTextureDestroyed(SurfaceTexture surface) {
                return true;
            }

            @Override public void onSurfaceTextureUpdated(SurfaceTexture surface) {}
        });
        root.addView(previewView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        root.addView(new ReticleOverlay(this), new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        FrameLayout chrome = new FrameLayout(this);
        chrome.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                android.graphics.Insets edges = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                view.setPadding(edges.left, edges.top, edges.right, edges.bottom);
            } else {
                view.setPadding(
                        insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom());
            }
            return insets;
        });

        TextView title = new TextView(this);
        title.setText("Scan PC QR code");
        title.setTextColor(0xFFF6F2FA);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f);
        title.setGravity(Gravity.CENTER);
        FrameLayout.LayoutParams titleParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP);
        titleParams.topMargin = dp(24);
        titleParams.leftMargin = dp(24);
        titleParams.rightMargin = dp(24);
        chrome.addView(title, titleParams);

        LinearLayout bottom = new LinearLayout(this);
        bottom.setOrientation(LinearLayout.VERTICAL);
        bottom.setGravity(Gravity.CENTER_HORIZONTAL);
        bottom.setPadding(dp(24), dp(12), dp(24), dp(28));

        hintView = new TextView(this);
        hintView.setText(DEFAULT_HINT);
        hintView.setTextColor(0xFFDCD6E8);
        hintView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f);
        hintView.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams hintParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hintParams.bottomMargin = dp(18);
        bottom.addView(hintView, hintParams);

        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.CENTER);

        torchButton = makePillButton("Flash", false);
        torchButton.setVisibility(View.GONE);
        torchButton.setOnClickListener(view -> toggleTorch());
        LinearLayout.LayoutParams torchParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, dp(44));
        torchParams.rightMargin = dp(12);
        actions.addView(torchButton, torchParams);

        Button cancelButton = makePillButton("Cancel", true);
        cancelButton.setOnClickListener(view -> {
            setResult(RESULT_CANCELED);
            finish();
        });
        actions.addView(cancelButton, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, dp(44)));

        bottom.addView(actions);
        chrome.addView(bottom, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM));

        root.addView(chrome, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(root);
    }

    private Button makePillButton(String label, boolean primary) {
        Button button = new Button(this);
        button.setAllCaps(false);
        button.setText(label);
        button.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f);
        button.setTextColor(primary ? 0xFF15121B : 0xFFF4EFFA);
        button.setPadding(dp(22), 0, dp(22), 0);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(22));
        bg.setColor(primary ? 0xFFD8D0FF : 0xCC211C2B);
        if (!primary) {
            bg.setStroke(dp(1), 0x66D8D0FF);
        }
        button.setBackground(bg);
        return button;
    }

    private void selectCamera() {
        CameraManager manager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
        if (manager == null) {
            finishWithError("No camera available on this device.");
            return;
        }
        try {
            String[] ids = manager.getCameraIdList();
            if (ids.length == 0) {
                finishWithError("No camera available on this device.");
                return;
            }
            String chosen = ids[0];
            for (String id : ids) {
                CameraCharacteristics chars = manager.getCameraCharacteristics(id);
                Integer facing = chars.get(CameraCharacteristics.LENS_FACING);
                if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                    chosen = id;
                    break;
                }
            }
            cameraId = chosen;
            CameraCharacteristics chars = manager.getCameraCharacteristics(chosen);
            Integer orientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION);
            sensorOrientation = orientation != null ? orientation : 90;
            Boolean flash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
            hasFlash = flash != null && flash;
            if (torchButton != null) {
                torchButton.setVisibility(hasFlash ? View.VISIBLE : View.GONE);
            }
            int[] afModes = chars.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
            continuousFocus = false;
            if (afModes != null) {
                for (int mode : afModes) {
                    if (mode == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE) {
                        continuousFocus = true;
                        break;
                    }
                }
            }
            StreamConfigurationMap map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            if (map != null) {
                previewSize = chooseSize(map.getOutputSizes(SurfaceTexture.class), 1280, 720);
                analysisSize = chooseSize(map.getOutputSizes(ImageFormat.YUV_420_888), 960, 720);
            }
        } catch (CameraAccessException error) {
            finishWithError("Could not open the camera.");
        }
    }

    private static Size chooseSize(Size[] choices, int targetW, int targetH) {
        if (choices == null || choices.length == 0) {
            return new Size(targetW, targetH);
        }
        Size best = choices[0];
        long bestScore = Long.MAX_VALUE;
        int targetArea = targetW * targetH;
        for (Size option : choices) {
            int w = option.getWidth();
            int h = option.getHeight();
            if (w > 1920 || h > 1440 || w < 640 || h < 480) {
                continue;
            }
            long score = Math.abs((long) w * h - targetArea);
            if (score < bestScore) {
                bestScore = score;
                best = option;
            }
        }
        return best;
    }

    @Override protected void onResume() {
        super.onResume();
        if (cameraId == null) return;
        startCameraThread();
        if (previewView != null && previewView.isAvailable()) {
            configureTransform(previewView.getWidth(), previewView.getHeight());
            openCameraIfReady();
        }
    }

    @Override protected void onPause() {
        closeCamera();
        stopCameraThread();
        super.onPause();
    }

    @Override public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (previewView != null && previewView.isAvailable()) {
            previewView.post(() -> configureTransform(previewView.getWidth(), previewView.getHeight()));
        }
    }

    @Override protected void onDestroy() {
        decoder.shutdownNow();
        super.onDestroy();
    }

    private void startCameraThread() {
        if (cameraThread != null) return;
        cameraThread = new HandlerThread("SonaQrCamera");
        cameraThread.start();
        cameraHandler = new Handler(cameraThread.getLooper());
    }

    private void stopCameraThread() {
        if (cameraThread == null) return;
        cameraThread.quitSafely();
        try {
            cameraThread.join(1000);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
        cameraThread = null;
        cameraHandler = null;
    }

    private void openCameraIfReady() {
        if (cameraId == null || previewView == null || !previewView.isAvailable() || finished.get()) {
            return;
        }
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return;
        }
        synchronized (cameraLock) {
            if (cameraDevice != null) return;
        }
        CameraManager manager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
        if (manager == null) {
            finishWithError("No camera available on this device.");
            return;
        }
        try {
            manager.openCamera(cameraId, new CameraDevice.StateCallback() {
                @Override public void onOpened(CameraDevice camera) {
                    synchronized (cameraLock) {
                        if (isFinishing() || isDestroyed() || cameraHandler == null) {
                            camera.close();
                            return;
                        }
                        cameraDevice = camera;
                    }
                    startPreviewSession();
                }

                @Override public void onDisconnected(CameraDevice camera) {
                    camera.close();
                    synchronized (cameraLock) {
                        if (cameraDevice == camera) cameraDevice = null;
                    }
                }

                @Override public void onError(CameraDevice camera, int error) {
                    camera.close();
                    synchronized (cameraLock) {
                        if (cameraDevice == camera) cameraDevice = null;
                    }
                    runOnUiThread(() -> finishWithError("Could not start camera preview."));
                }
            }, cameraHandler);
        } catch (CameraAccessException | SecurityException error) {
            finishWithError("Could not open the camera.");
        }
    }

    private void startPreviewSession() {
        SurfaceTexture texture = previewView.getSurfaceTexture();
        if (texture == null) return;
        texture.setDefaultBufferSize(previewSize.getWidth(), previewSize.getHeight());
        Surface preview = new Surface(texture);
        ImageReader reader = ImageReader.newInstance(
                analysisSize.getWidth(), analysisSize.getHeight(), ImageFormat.YUV_420_888, 2);
        reader.setOnImageAvailableListener(this::onImageAvailable, cameraHandler);

        synchronized (cameraLock) {
            if (cameraDevice == null) {
                preview.release();
                reader.close();
                return;
            }
            previewSurface = preview;
            imageReader = reader;
            try {
                previewRequest = cameraDevice.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                previewRequest.addTarget(preview);
                previewRequest.addTarget(reader.getSurface());
                if (continuousFocus) {
                    previewRequest.set(CaptureRequest.CONTROL_AF_MODE,
                            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
                }
                previewRequest.set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON);
                applyTorchToRequest();

                cameraDevice.createCaptureSession(
                        Arrays.asList(preview, reader.getSurface()),
                        new CameraCaptureSession.StateCallback() {
                            @Override public void onConfigured(CameraCaptureSession session) {
                                synchronized (cameraLock) {
                                    if (cameraDevice == null || previewRequest == null) {
                                        session.close();
                                        return;
                                    }
                                    captureSession = session;
                                    try {
                                        session.setRepeatingRequest(
                                                previewRequest.build(), null, cameraHandler);
                                    } catch (CameraAccessException ignored) {}
                                }
                            }

                            @Override public void onConfigureFailed(CameraCaptureSession session) {
                                runOnUiThread(() -> finishWithError("Could not start camera preview."));
                            }
                        },
                        cameraHandler);
            } catch (CameraAccessException error) {
                runOnUiThread(() -> finishWithError("Could not start camera preview."));
            }
        }
    }

    private void closeCamera() {
        synchronized (cameraLock) {
            if (captureSession != null) {
                captureSession.close();
                captureSession = null;
            }
            if (cameraDevice != null) {
                cameraDevice.close();
                cameraDevice = null;
            }
            if (imageReader != null) {
                imageReader.close();
                imageReader = null;
            }
            if (previewSurface != null) {
                previewSurface.release();
                previewSurface = null;
            }
            previewRequest = null;
        }
    }

    private void toggleTorch() {
        if (!hasFlash) return;
        torchOn = !torchOn;
        if (torchButton != null) {
            torchButton.setText(torchOn ? "Flash on" : "Flash");
        }
        synchronized (cameraLock) {
            if (captureSession == null || previewRequest == null || cameraHandler == null) return;
            applyTorchToRequest();
            try {
                captureSession.setRepeatingRequest(previewRequest.build(), null, cameraHandler);
            } catch (CameraAccessException ignored) {}
        }
    }

    private void applyTorchToRequest() {
        if (previewRequest == null) return;
        previewRequest.set(CaptureRequest.FLASH_MODE,
                torchOn ? CaptureRequest.FLASH_MODE_TORCH : CaptureRequest.FLASH_MODE_OFF);
    }

    private void onImageAvailable(ImageReader reader) {
        Image image = null;
        try {
            image = reader.acquireLatestImage();
            if (image == null || finished.get() || !decoding.compareAndSet(false, true)) {
                return;
            }
            int width = image.getWidth();
            int height = image.getHeight();
            Image.Plane plane = image.getPlanes()[0];
            ByteBuffer buffer = plane.getBuffer();
            int rowStride = plane.getRowStride();
            int pixelStride = plane.getPixelStride();
            int needed = width * height;
            if (yBuffer == null || yBuffer.length != needed) {
                yBuffer = new byte[needed];
            }
            if (pixelStride == 1 && rowStride == width) {
                buffer.get(yBuffer, 0, needed);
            } else if (pixelStride == 1) {
                for (int row = 0; row < height; row++) {
                    buffer.position(row * rowStride);
                    buffer.get(yBuffer, row * width, width);
                }
            } else {
                for (int row = 0; row < height; row++) {
                    int rowBase = row * rowStride;
                    int outBase = row * width;
                    for (int col = 0; col < width; col++) {
                        yBuffer[outBase + col] = buffer.get(rowBase + col * pixelStride);
                    }
                }
            }
            final byte[] frame = yBuffer;
            decoder.execute(() -> {
                try {
                    if (finished.get()) return;
                    String result = nativeDecodeQr(frame, width, height);
                    if (result == null) {
                        maybeResetHint();
                        return;
                    }
                    if (result.startsWith("valid:")) {
                        String code = result.substring("valid:".length());
                        if (finished.compareAndSet(false, true)) {
                            runOnUiThread(() -> {
                                if (root != null) {
                                    root.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK);
                                }
                                Intent data = new Intent();
                                data.putExtra(EXTRA_CODE, code);
                                setResult(RESULT_OK, data);
                                finish();
                            });
                        }
                    } else if ("other".equals(result)) {
                        nonSonaNoticeUntil = System.currentTimeMillis() + 1800L;
                        runOnUiThread(() -> {
                            if (hintView != null && !finished.get()) {
                                hintView.setText("That’s not a Sona pairing QR code");
                            }
                        });
                    }
                } finally {
                    decoding.set(false);
                }
            });
        } catch (Throwable error) {
            decoding.set(false);
        } finally {
            if (image != null) {
                image.close();
            }
        }
    }

    private void maybeResetHint() {
        if (nonSonaNoticeUntil != 0 && System.currentTimeMillis() >= nonSonaNoticeUntil) {
            nonSonaNoticeUntil = 0;
            runOnUiThread(() -> {
                if (hintView != null && !finished.get()) {
                    hintView.setText(DEFAULT_HINT);
                }
            });
        }
    }

    private void configureTransform(int viewWidth, int viewHeight) {
        if (previewView == null || viewWidth <= 0 || viewHeight <= 0) return;
        Display display = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? getDisplay()
                : getWindowManager().getDefaultDisplay();
        int rotation = display != null ? display.getRotation() : Surface.ROTATION_0;
        boolean swapped = sensorOrientation == 90 || sensorOrientation == 270;
        float natW = swapped ? previewSize.getHeight() : previewSize.getWidth();
        float natH = swapped ? previewSize.getWidth() : previewSize.getHeight();
        float cx = viewWidth * 0.5f;
        float cy = viewHeight * 0.5f;
        float rotateDeg = switch (rotation) {
            case Surface.ROTATION_90 -> -90f;
            case Surface.ROTATION_180 -> 180f;
            case Surface.ROTATION_270 -> 90f;
            default -> 0f;
        };
        float dispW = (rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270) ? natH : natW;
        float dispH = (rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270) ? natW : natH;
        float cropScale = Math.max(viewWidth / dispW, viewHeight / dispH);

        Matrix matrix = new Matrix();
        matrix.setScale(natW / viewWidth, natH / viewHeight, cx, cy);
        if (rotateDeg != 0f) {
            matrix.postRotate(rotateDeg, cx, cy);
        }
        matrix.postScale(cropScale, cropScale, cx, cy);
        previewView.setTransform(matrix);
    }

    private void finishWithError(String message) {
        Intent data = new Intent();
        data.putExtra(EXTRA_ERROR, message);
        setResult(RESULT_CANCELED, data);
        finish();
    }

    private int dp(int value) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics()));
    }

    private final class ReticleOverlay extends View {
        private final Paint scrimPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint clearPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint cornerPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF box = new RectF();

        ReticleOverlay(Context context) {
            super(context);
            setLayerType(LAYER_TYPE_HARDWARE, null);
            scrimPaint.setColor(0x880D0B12);
            clearPaint.setXfermode(new PorterDuffXfermode(PorterDuff.Mode.CLEAR));
            cornerPaint.setColor(0xFFD8D0FF);
            cornerPaint.setStyle(Paint.Style.STROKE);
            cornerPaint.setStrokeCap(Paint.Cap.ROUND);
            cornerPaint.setStrokeWidth(dp(4));
        }

        @Override protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            float w = getWidth();
            float h = getHeight();
            float side = Math.min(Math.min(w, h) * 0.68f, dp(300));
            float left = (w - side) * 0.5f;
            float top = (h - side) * 0.46f;
            float radius = dp(18);
            box.set(left, top, left + side, top + side);

            canvas.drawRect(0f, 0f, w, h, scrimPaint);
            canvas.drawRoundRect(box, radius, radius, clearPaint);

            float arm = dp(28);
            float r = radius;
            // Top-left bracket
            canvas.drawArc(left, top, left + 2 * r, top + 2 * r, 180f, 90f, false, cornerPaint);
            canvas.drawLine(left + r, top, left + arm, top, cornerPaint);
            canvas.drawLine(left, top + r, left, top + arm, cornerPaint);
            // Top-right bracket
            canvas.drawArc(left + side - 2 * r, top, left + side, top + 2 * r, 270f, 90f, false, cornerPaint);
            canvas.drawLine(left + side - arm, top, left + side - r, top, cornerPaint);
            canvas.drawLine(left + side, top + r, left + side, top + arm, cornerPaint);
            // Bottom-left bracket
            canvas.drawArc(left, top + side - 2 * r, left + 2 * r, top + side, 90f, 90f, false, cornerPaint);
            canvas.drawLine(left + r, top + side, left + arm, top + side, cornerPaint);
            canvas.drawLine(left, top + side - arm, left, top + side - r, cornerPaint);
            // Bottom-right bracket
            canvas.drawArc(left + side - 2 * r, top + side - 2 * r, left + side, top + side, 0f, 90f, false, cornerPaint);
            canvas.drawLine(left + side - arm, top + side, left + side - r, top + side, cornerPaint);
            canvas.drawLine(left + side, top + side - arm, left + side, top + side - r, cornerPaint);
        }
    }

    private static native String nativeDecodeQr(byte[] yData, int width, int height);
}
