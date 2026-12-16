import UIKit
import AVFoundation
import ImageIO
import PhotosUI
import VisionKit
import UniformTypeIdentifiers

// PHPicker and DataScanner hold weak delegates. Keep the one active request alive
// until cancellation or delivery, including a swipe down on the sheet.
private final class Picker: NSObject, PHPickerViewControllerDelegate,
                            DataScannerViewControllerDelegate, UIAdaptivePresentationControllerDelegate {
    static var active: Picker?
    var purpose: Int32 = 0
    var request: UInt64 = 0

    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        Picker.active = nil
        guard let provider = results.first?.itemProvider else { return }
        let (purpose, request) = (self.purpose, self.request)
        provider.loadFileRepresentation(forTypeIdentifier: UTType.image.identifier) { url, _ in
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 2048
            ]
            guard let url, let source = CGImageSourceCreateWithURL(url as CFURL, nil),
                  let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
                  let bytes = UIImage(cgImage: image).jpegData(compressionQuality: 0.92) else {
                sona_image(purpose, request, nil, 0)
                return
            }
            bytes.withUnsafeBytes { buffer in
                sona_image(purpose, request, buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count)
            }
        }
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        Picker.active = nil
    }

    @objc func cancel() {
        sona_controller()?.dismiss(animated: true)
        Picker.active = nil
    }

    func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem],
                     allItems: [RecognizedItem]) {
        guard Picker.active === self else { return }
        for item in items {
            if case .barcode(let code) = item, let text = code.payloadStringValue {
                scanner.stopScanning()
                cancel()
                sona_link(text, true)
                return
            }
        }
    }

    func dataScanner(_ scanner: DataScannerViewController,
                     becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
        cancel()
        sona_link("", true)
    }
}

@_cdecl("sona_pick")
func pick(_ purpose: Int32, _ request: UInt64) -> Bool {
    guard let root = sona_controller(), root.presentedViewController == nil else { return false }
    var config = PHPickerConfiguration()
    config.filter = .images
    config.selectionLimit = 1
    let picker = PHPickerViewController(configuration: config)
    let delegate = Picker()
    delegate.purpose = purpose
    delegate.request = request
    Picker.active = delegate
    picker.delegate = delegate
    picker.presentationController?.delegate = delegate
    root.present(picker, animated: true)
    return true
}

@_cdecl("sona_scan")
func scan() -> Bool {
    guard DataScannerViewController.isSupported, DataScannerViewController.isAvailable,
          let root = sona_controller(), root.presentedViewController == nil else { return false }
    AVCaptureDevice.requestAccess(for: .video) { granted in
        DispatchQueue.main.async {
            guard granted, root.presentedViewController == nil else {
                sona_link("", true)
                return
            }
            let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                                     isHighlightingEnabled: true)
            let delegate = Picker()
            Picker.active = delegate
            scanner.delegate = delegate
            scanner.title = "Scan Sona pairing code"
            scanner.navigationItem.leftBarButtonItem = UIBarButtonItem(barButtonSystemItem: .cancel,
                target: delegate, action: #selector(Picker.cancel))
            let nav = UINavigationController(rootViewController: scanner)
            nav.presentationController?.delegate = delegate
            root.present(nav, animated: true) {
                do { try scanner.startScanning() }
                catch { delegate.cancel(); sona_link("", true) }
            }
        }
    }
    return true
}
