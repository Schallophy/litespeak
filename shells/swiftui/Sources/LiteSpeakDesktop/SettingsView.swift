import LiteSpeak
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        TabView {
            GeneralSettings()
                .tabItem { Label("General", systemImage: "gearshape") }

            AudioSettings()
                .tabItem { Label("Audio", systemImage: "waveform") }

            AboutSettings()
                .tabItem { Label("About", systemImage: "info.circle") }
        }
        .padding(18)
        .frame(width: 460)
    }
}

private struct GeneralSettings: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        Form {
            Section {
                Toggle("Sort members by name", isOn: $model.preferences.sortMembersByName)
            }
        }
        .formStyle(.grouped)
    }
}

private struct AudioSettings: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        Form {
            Section("Microphone") {
                Slider(value: $model.preferences.micGain, in: 0.2...4.0) {
                    Text("Gain")
                } minimumValueLabel: {
                    Text("0.2×")
                } maximumValueLabel: {
                    Text("4×")
                }
                .onChange(of: model.preferences.micGain) { _, gain in
                    model.setMicGain(gain)
                }
                Text("Applied by the core before the voice gate. Audio device capture is not implemented in this shell.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }
}

private struct AboutSettings: View {
    @EnvironmentObject private var model: SessionModel

    private var info: [String: Any] {
        Bridge.info()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("LiteSpeak")
                .font(.title2.weight(.semibold))

            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 6) {
                GridRow {
                    Text("Core").foregroundStyle(.secondary)
                    Text(info["core"] as? String ?? "unknown")
                }
                GridRow {
                    Text("tsclientlib").foregroundStyle(.secondary)
                    Text(info["tsclientlib"] as? String ?? "unknown")
                }
                GridRow {
                    Text("ABI").foregroundStyle(.secondary)
                    Text(String(describing: info["abi"] ?? litespeakAbiVersion))
                }
            }

            Divider()

            HStack {
                Text("Identity")
                    .foregroundStyle(.secondary)
                Spacer()
                Button("Copy…") { model.copyIdentity() }
                    .disabled(model.identity == nil)
            }

            Spacer()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
