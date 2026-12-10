import SwiftUI

/// First launch: three intro pages, then asks for notification permission. Lives only on the device.
struct OnboardingView: View {
    @AppStorage("onboardingDone") private var done = false
    @State private var page = 0
    private let pages = ["Plan your week", "Work offline", "Stay in sync"]

    var body: some View {
        VStack {
            Text(pages[page]).font(.title)
            Button(page < pages.count - 1 ? "Next" : "Get started") { advance() }
        }
    }

    private func advance() {
        if page < pages.count - 1 {
            page += 1
        } else {
            requestNotifications()
            done = true
        }
    }

    private func requestNotifications() {
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .badge]) { _, _ in }
    }
}
