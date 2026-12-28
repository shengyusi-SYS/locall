import Foundation
import Network
import Capacitor
import UIKit

// This actor belongs to the application process. Recreating a bridge, dismissing a
// WebView, or moving a scene to the background never releases its Rust host.
actor NodeHostProcess {
    static let shared = NodeHostProcess()
    private var host: MobileHost?
    private let paths = NWPathMonitor()

    private func getHost() async throws -> MobileHost {
        if let host { return host }
        var directory = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask,
            appropriateFor: nil, create: true
        ).appendingPathComponent("Locall", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        let defaultName = await MainActor.run { UIDevice.current.name }
        // Another bridge call may have opened the host while MainActor supplied the name.
        if let host { return host }
        let created = MobileHost(dataDir: directory.path, defaultName: defaultName)
        host = created
        paths.pathUpdateHandler = { path in
            var gateways: [String: [String]] = [:]
            for endpoint in path.gateways {
                guard case let .hostPort(.ipv6(ip), _) = endpoint,
                      let nic = ip.interface ?? (path.availableInterfaces.count == 1 ? path.availableInterfaces.first : nil)
                else { continue }
                let address = String(describing: ip).prefix { $0 != "%" }
                gateways[nic.name, default: []].append(String(address))
            }
            created.setNetworks(networks: [], ipv6Gateways: gateways)
        }
        paths.start(queue: DispatchQueue(label: "fun.eztools.locall.routes"))
        return created
    }

    func resume() async throws -> HostInfo { try await getHost().resume() }
}

@objc(NodeHostPlugin)
public final class NodeHostPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "NodeHostPlugin"
    public let jsName = "NodeHost"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "initialize", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "resume", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "acknowledgeInvitations", returnType: CAPPluginReturnPromise)
    ]

    @objc func initialize(_ call: CAPPluginCall) {
        resume(call)
    }
    @objc func acknowledgeInvitations(_ call: CAPPluginCall) {
        call.getArray("ids", String.self)?.forEach(InvitationInbox.remove)
        call.resolve()
    }

    @objc func resume(_ call: CAPPluginCall) {
        Task { @MainActor in
            do {
                let info = try await NodeHostProcess.shared.resume()
                var result: [String: Any] = ["state": info.state]
                result["sharedInvitations"] = await InvitationInbox.pending()
                if let url = info.managementUrl { result["managementUrl"] = url }
                if let token = info.setupToken { result["setupToken"] = token }
                if let error = info.lastError {
                    result["lastError"] = ["code": error.code, "message": error.message]
                }
                call.resolve(result)
            } catch let HostError.Failure(code, reason) {
                call.reject(reason, code)
            } catch {
                call.reject("Local forwarding unavailable. Reopen the app", "HOST_UNAVAILABLE", error)
            }
        }
    }
}
