import Foundation
import Capacitor
import UIKit

// This actor belongs to the application process. Recreating a bridge, dismissing a
// WebView, or moving a scene to the background never releases its Rust host.
actor NodeHostProcess {
    static let shared = NodeHostProcess()
    private var host: MobileHost?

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
        return created
    }

    func resume() async throws -> HostInfo { try await getHost().resume() }
    func start() async throws -> HostInfo { try await getHost().start() }
    func stop() async throws -> HostInfo { try await getHost().stop() }
    func status() async throws -> HostInfo {
        guard let host else { return stopped() }
        return try await host.status()
    }
    private func stopped() -> HostInfo {
        HostInfo(managementUrl: nil, state: "stopped", lanDiscoveryActive: false, setupToken: nil, lastError: nil)
    }
}

@objc(NodeHostPlugin)
public final class NodeHostPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "NodeHostPlugin"
    public let jsName = "NodeHost"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "initialize", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "resume", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "acknowledgeInvitations", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "start", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "stop", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "status", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getHosting", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "setHosting", returnType: CAPPluginReturnPromise)
    ]

    @objc func initialize(_ call: CAPPluginCall) {
        resume(call)
    }
    @objc func resume(_ call: CAPPluginCall) {
        perform(call, includeInvitations: true) { try await NodeHostProcess.shared.resume() }
    }
    @objc func acknowledgeInvitations(_ call: CAPPluginCall) {
        call.getArray("ids", String.self)?.forEach(InvitationInbox.remove)
        call.resolve()
    }
    @objc func start(_ call: CAPPluginCall) {
        perform(call) { try await NodeHostProcess.shared.start() }
    }
    @objc func stop(_ call: CAPPluginCall) {
        perform(call) { try await NodeHostProcess.shared.stop() }
    }
    @objc func status(_ call: CAPPluginCall) {
        perform(call) { try await NodeHostProcess.shared.status() }
    }
    @objc func getHosting(_ call: CAPPluginCall) {
        call.resolve(["supported": false, "enabled": false, "reason": "iOS manages startup for this app"])
    }
    @objc func setHosting(_ call: CAPPluginCall) {
        call.reject("iOS manages startup for this app", "HOSTING_UNSUPPORTED")
    }

    private func perform(_ call: CAPPluginCall, includeInvitations: Bool = false,
                         operation: @escaping () async throws -> HostInfo) {
        Task { @MainActor in
            do {
                let info = try await operation()
                var result: [String: Any] = ["state": info.state]
                if includeInvitations { result["sharedInvitations"] = await InvitationInbox.pending() }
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
