import Foundation

final class APIClient {
    static let shared = APIClient()
    private let base = URL(string: "https://api.example.com")!

    func request<T: Decodable>(method: String, path: String, body: Encodable? = nil) async throws -> T {
        var request = URLRequest(url: base.appendingPathComponent(path))
        request.httpMethod = method
        if let body {
            request.httpBody = try JSONEncoder().encode(body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let (data, _) = try await URLSession.shared.data(for: request)
        return try JSONDecoder().decode(T.self, from: data)
    }
}
