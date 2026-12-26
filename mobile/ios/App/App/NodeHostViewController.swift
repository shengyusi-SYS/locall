import Capacitor
import UIKit
import WebKit

@objc(NodeHostViewController)
class NodeHostViewController: CAPBridgeViewController {
    override func capacitorDidLoad() {
        let canvas = UIColor(named: "LocallCanvas") ?? .systemBackground
        webView?.backgroundColor = canvas
        webView?.scrollView.backgroundColor = canvas
        bridge?.registerPluginInstance(NodeHostPlugin())
    }
}
