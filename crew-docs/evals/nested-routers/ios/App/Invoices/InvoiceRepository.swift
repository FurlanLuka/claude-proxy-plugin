import Foundation

struct Invoice: Codable, Identifiable {
    let id: String
    let total: Int
    let status: String
}

final class InvoiceRepository {
    func loadInvoices() async throws -> [Invoice] {
        try await Networker.shared.send(endpoint: .invoiceList)
    }

    func sendInvoice(id: String) async throws -> Invoice {
        try await Networker.shared.send(endpoint: .invoiceSend(id: id))
    }
}
