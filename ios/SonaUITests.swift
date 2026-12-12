import XCTest

final class SonaUITests: XCTestCase {
    let app = XCUIApplication()
    var surface: XCUIElement { app.descendants(matching: .any)["Sona"] }

    func waitFor(_ predicate: String) {
        let condition = NSPredicate(format: predicate)
        let result = XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: condition, object: surface)], timeout: 20)
        XCTAssertEqual(result, .completed, "\(predicate)\n\(app.debugDescription)")
    }

    func capture(_ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testLibraryAndPlayback() throws {
        continueAfterFailure = false
        app.launchEnvironment = ["SONA_UI_TEST": "1", "SONA_SEED": "1"]
        app.launch()
        XCTAssertTrue(surface.waitForExistence(timeout: 45))
        waitFor("label == 'Home' AND value == 'Paused'")
        capture("Home")
        let frame = app.frame
        let wide = frame.width >= 620
        func tap(_ x: CGFloat, _ y: CGFloat) {
            app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: y)).tap()
        }
        let bottom: CGFloat = wide ? 20 : 34
        let tabY = frame.height - bottom - 26
        if wide { tap(38, frame.midY + 28) }
        else { tap(frame.width * 0.625, tabY) }
        waitFor("label == 'Your Library'")
        capture("Library")
        let miniY = frame.height - bottom - (wide ? 33 : 85)
        tap(frame.width - 83, miniY)
        waitFor("value == 'Playing'")
        sleep(2)
        tap(frame.width - 83, miniY)
        waitFor("value == 'Paused'")
        tap(frame.midX, miniY)
        waitFor("label == 'Now playing'")
        capture("Player")
        XCUIDevice.shared.orientation = .landscapeLeft
        sleep(1)
        capture("Landscape")
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(surface.waitForExistence(timeout: 10))
        app.terminate()
        app.launchEnvironment = ["SONA_UI_TEST": "1"]
        app.launch()
        waitFor("label == 'Home' AND value == 'Paused'")
    }
}
