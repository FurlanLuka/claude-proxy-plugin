import Foundation

/// Every backend call the app makes. The path is relative to the versioned base URL.
enum Endpoint {
    case invoiceList
    case invoiceCreate
    case invoiceSend(id: String)
    case paymentRecord
    case paymentRefund(id: String)

    var method: String {
        switch self {
        case .invoiceList: "GET"
        case .invoiceCreate, .invoiceSend, .paymentRecord, .paymentRefund: "POST"
        }
    }

    var path: String {
        switch self {
        case .invoiceList: "invoices"
        case .invoiceCreate: "invoices"
        case .invoiceSend(let id): "invoices/\(id)/send"
        case .paymentRecord: "payments"
        case .paymentRefund(let id): "payments/\(id)/refund"
        }
    }
}
