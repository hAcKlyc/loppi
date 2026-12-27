// macOS synthetic-only timing host. The Python parent owns the disposable
// Core. No TCP listener, Tauri permissions, external page or persistent data.
import AppKit
import WebKit

final class Bridge: NSObject, WKScriptMessageHandlerWithReply {
    let ipc = DispatchQueue(label: "loppi.read.bench")
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage,
                               replyHandler: @escaping (Any?, String?) -> Void) {
        guard let body = message.body as? String else { exit(2) }
        ipc.async {
            print(body)
            fflush(stdout)
            guard let response = readLine() else { exit(0) }
            DispatchQueue.main.async { replyHandler(response, nil) }
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
config.userContentController.addScriptMessageHandler(Bridge(), contentWorld: .page, name: "bench")
let frame = NSRect(x: 0, y: 0, width: 1280, height: 860)
let window = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel],
                     backing: .buffered, defer: false)
let view = WKWebView(frame: frame, configuration: config)
window.contentView = view
window.ignoresMouseEvents = true
// Occluded WKWebViews suspend animation frames. Keep this non-activating,
// click-through synthetic panel composited without covering user work.
window.alphaValue = 0.02
window.orderFrontRegardless()
let html = try String(contentsOfFile: CommandLine.arguments[1], encoding: .utf8)
view.loadHTMLString(html, baseURL: URL(string: "https://localhost/"))
DispatchQueue.main.asyncAfter(deadline: .now() + 180) { exit(3) }
app.run()
