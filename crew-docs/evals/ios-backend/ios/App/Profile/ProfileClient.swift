import Foundation

struct Profile: Codable {
    let displayName: String
    let timezone: String
}

final class ProfileClient {
    func fetchProfile() async throws -> Profile {
        try await APIClient.shared.request(method: "GET", path: "/profile")
    }

    func saveProfile(_ profile: Profile) async throws -> Profile {
        try await APIClient.shared.request(method: "PUT", path: "/profile", body: profile)
    }
}
