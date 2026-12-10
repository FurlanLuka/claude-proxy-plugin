import Foundation

/// Edits made without a connection wait here until the next sync.
final class OfflineQueue {
    private var pending: [Change] = []
    private var lastVersion = 0
    private let client = SyncClient()

    func enqueue(_ change: Change) {
        pending.append(change)
    }

    func flush() async throws {
        let result = try await client.pushChanges(pending)
        pending.removeAll { !result.conflicts.contains($0.id) }
        let incoming = try await client.pullChanges(since: lastVersion)
        lastVersion = incoming.map(\.version).max() ?? lastVersion
    }
}
