import Foundation

struct Change: Codable {
    let id: String
    let entity: String
    let version: Int
}

struct PushResult: Codable {
    let conflicts: [String]
}

final class SyncClient {
    func pullChanges(since version: Int) async throws -> [Change] {
        try await APIClient.shared.request(method: "GET", path: "/sync/changes?since=\(version)")
    }

    func pushChanges(_ changes: [Change]) async throws -> PushResult {
        try await APIClient.shared.request(method: "POST", path: "/sync/push", body: ["changes": changes])
    }
}
