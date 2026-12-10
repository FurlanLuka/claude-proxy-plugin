import Foundation

struct Payment: Codable {
    let id: String
    let cents: Int
}

final class PaymentRepository {
    func pay(invoiceId: String, cents: Int) async throws -> Payment {
        try await Networker.shared.send(endpoint: .paymentRecord, body: ["invoiceId": invoiceId, "cents": "\(cents)"])
    }

    func refund(paymentId: String) async throws -> Payment {
        try await Networker.shared.send(endpoint: .paymentRefund(id: paymentId))
    }
}
