import SwiftUI

struct ProfileView: View {
    @State private var name = ""
    private let client = ProfileClient()

    var body: some View {
        Form {
            TextField("Name", text: $name)
            Button("Save") {
                Task { _ = try? await client.saveProfile(Profile(displayName: name, timezone: TimeZone.current.identifier)) }
            }
        }
        .task { name = (try? await client.fetchProfile().displayName) ?? "" }
    }
}
