import SwiftUI

/// Theme and text size. Stored on the device only; the backend never sees it.
struct AppearanceSettingsView: View {
    @AppStorage("theme") private var theme = "system"
    @AppStorage("textScale") private var textScale = 1.0

    var body: some View {
        Form {
            Picker("Theme", selection: $theme) {
                Text("System").tag("system")
                Text("Light").tag("light")
                Text("Dark").tag("dark")
            }
            Slider(value: $textScale, in: 0.8...1.6)
            Button("Reset") { reset() }
        }
    }

    private func reset() {
        theme = "system"
        textScale = 1.0
    }
}
