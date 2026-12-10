import SwiftUI

struct InvoiceListView: View {
    @State private var invoices: [Invoice] = []
    private let repository = InvoiceRepository()

    var body: some View {
        List(invoices) { invoice in
            HStack {
                Text(invoice.status)
                Spacer()
                if invoice.status == "draft" {
                    Button("Send") { Task { try? await send(invoice) } }
                }
            }
        }
        .task { invoices = (try? await repository.loadInvoices()) ?? [] }
    }

    private func send(_ invoice: Invoice) async throws {
        _ = try await repository.sendInvoice(id: invoice.id)
        invoices = try await repository.loadInvoices()
    }
}
