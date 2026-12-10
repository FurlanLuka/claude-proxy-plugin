import SwiftUI

struct PaymentSheetView: View {
    let invoiceId: String
    @State private var amount = ""
    @State private var failed = false
    private let repository = PaymentRepository()

    var body: some View {
        Form {
            TextField("Amount", text: $amount)
            Button("Pay") { Task { await pay() } }
            if failed { Text("Payment failed").foregroundColor(.red) }
        }
    }

    private func pay() async {
        guard let cents = Int(amount) else { return }
        failed = (try? await repository.pay(invoiceId: invoiceId, cents: cents)) == nil
    }
}
