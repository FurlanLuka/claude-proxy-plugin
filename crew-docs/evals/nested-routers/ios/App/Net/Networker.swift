import Foundation

final class Networker {
    static let shared = Networker()
    private let base = URL(string: "https://api.example.com/v1")!

    func send<T: Decodable>(endpoint: Endpoint, body: Encodable? = nil) async throws -> T {
        var request = URLRequest(url: base.appendingPathComponent(endpoint.path))
        request.httpMethod = endpoint.method
        if let body {
            request.httpBody = try JSONEncoder().encode(body)
        }
        let (data, _) = try await URLSession.shared.data(for: request)
        return try JSONDecoder().decode(T.self, from: data)
    }
}
