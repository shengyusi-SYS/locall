import UIKit
import UniformTypeIdentifiers

@MainActor
final class ShareViewController: UIViewController {
    private let message = UILabel()
    private let activity = UIActivityIndicatorView(style: .medium)
    private let primaryButton = UIButton(type: .system)
    private let cancelButton = UIButton(type: .system)
    private var receiveTask: Task<Void, Never>?
    private var canRetry = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        preferredContentSize = CGSize(width: 320, height: 240)

        let title = UILabel()
        title.text = "Locall"
        title.font = .preferredFont(forTextStyle: .headline)
        title.textAlignment = .center
        message.font = .preferredFont(forTextStyle: .body)
        message.textAlignment = .center
        message.numberOfLines = 0
        message.adjustsFontForContentSizeCategory = true
        primaryButton.titleLabel?.font = .preferredFont(forTextStyle: .headline)
        primaryButton.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        primaryButton.addTarget(self, action: #selector(primaryAction), for: .touchUpInside)
        cancelButton.setTitle(String(localized: "Cancel"), for: .normal)
        cancelButton.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        cancelButton.addTarget(self, action: #selector(cancel), for: .touchUpInside)

        let stack = UIStackView(arrangedSubviews: [title, message, activity, primaryButton, cancelButton])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 24),
            stack.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -24),
            stack.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor),
            stack.topAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -16)
        ])
        receive()
    }

    private func receive() {
        guard receiveTask == nil else { return }
        message.text = String(localized: "Saving invitation…")
        primaryButton.isHidden = true
        activity.isHidden = false
        activity.startAnimating()
        receiveTask = Task { [weak self] in
            guard let self else { return }
            do {
                let items = extensionContext?.inputItems as? [NSExtensionItem] ?? []
                var texts: [String] = []
                for item in items {
                    if let text = item.attributedContentText?.string {
                        append(text, to: &texts)
                    }
                    for provider in item.attachments ?? [] {
                        let types = [UTType.url, .plainText, .text]
                        guard let type = types.first(where: { provider.hasItemConformingToTypeIdentifier($0.identifier) }) else {
                            continue
                        }
                        append(try await loadText(provider, type: type), to: &texts)
                    }
                }
                try Task.checkCancellation()
                guard !texts.isEmpty else { throw ShareFailure.noText }
                guard texts.allSatisfy(InvitationInbox.save) else { throw ShareFailure.storage }
                message.text = String(localized: "Invitation saved. Open Locall to continue.")
                canRetry = false
            } catch is CancellationError {
                return
            } catch {
                canRetry = (error as? ShareFailure) != .noText
                message.text = error is ShareFailure ? error.localizedDescription : String(localized: "Couldn’t read the shared item. Try again.")
            }
            primaryButton.setTitle(canRetry ? String(localized: "Retry") : String(localized: "Done"), for: .normal)
            cancelButton.isHidden = !canRetry
            activity.stopAnimating()
            activity.isHidden = true
            primaryButton.isHidden = false
            receiveTask = nil
        }
    }

    private func append(_ text: String, to texts: inout [String]) {
        // Safari can supply the page title, formatted text and a URL for one share.
        let value = text.removingPercentEncoding ?? text
        guard let range = value.range(of: #"locall://invite/(?:v2|share)/[a-zA-Z0-9_-]+"#, options: .regularExpression) else { return }
        let invitation = String(value[range])
        guard let payload = invitation.split(separator: "/").last, payload.utf8.count <= 16 * 1024 else { return }
        if !texts.contains(invitation) { texts.append(invitation) }
    }

    private func loadText(_ provider: NSItemProvider, type: UTType) async throws -> String {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<String, Error>) in
            provider.loadItem(forTypeIdentifier: type.identifier, options: nil) { item, error in
                if let error {
                    continuation.resume(throwing: error)
                } else if let url = item as? URL {
                    if url.isFileURL { continuation.resume(throwing: ShareFailure.noText) }
                    else { continuation.resume(returning: url.absoluteString) }
                } else if let text = item as? String {
                    continuation.resume(returning: text)
                } else if let text = item as? NSAttributedString {
                    continuation.resume(returning: text.string)
                } else if let data = item as? Data, let text = String(data: data, encoding: .utf8) {
                    continuation.resume(returning: text)
                } else {
                    continuation.resume(throwing: ShareFailure.noText)
                }
            }
        }
    }

    @objc private func primaryAction() {
        if canRetry {
            receive()
        } else {
            extensionContext?.completeRequest(returningItems: nil, completionHandler: nil)
        }
    }

    @objc private func cancel() {
        receiveTask?.cancel()
        extensionContext?.cancelRequest(withError: NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError))
    }
}

private enum ShareFailure: LocalizedError {
    case noText
    case storage

    var errorDescription: String? {
        switch self {
        case .noText: return String(localized: "No Locall invitation found.")
        case .storage: return String(localized: "Couldn’t save the invitation. Try again.")
        }
    }
}
