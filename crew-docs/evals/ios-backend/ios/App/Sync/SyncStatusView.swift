import SwiftUI

struct SyncStatusView: View {
    @State private var syncing = false
    let queue: OfflineQueue

    var body: some View {
        Button(syncing ? "Syncing…" : "Sync now") {
            Task {
                syncing = true
                try? await queue.flush()
                syncing = false
            }
        }
    }
}
