import SwiftUI

/// The bottom of the sidebar: who you are, and the two audio switches.
///
/// The official client puts the microphone and the speaker here rather than in
/// the title bar, and this follows it: they are the two controls that are
/// pressed during a call, and the title bar is the one place on screen that
/// should not need touching.
///
/// **Your own status wears the member row's mark.** The same badge, from the
/// same entry, so the two cannot disagree about whether you are muted or
/// talking. An avatar here said nothing about either.
struct SidebarFooter: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        HStack(spacing: 8) {
            statusMark

            Text(model.ownDisplayName)
                .font(.callout.weight(.medium))
                .lineLimit(1)

            Spacer(minLength: 4)

            audioButton(icon: microphoneIcon, help: microphoneHelp) {
                model.toggleMicrophone()
            }

            audioButton(icon: speakerIcon, help: speakerHelp) {
                model.toggleSpeaker()
            }
        }
        .padding(.horizontal, 10)
        // The bar's height is fixed, not left to its contents. The chat column
        // has a bar at its bottom too, and the two are read together: their top
        // edges have to be one line across the window, or the layout looks
        // broken. A fixed height is the only way to keep them equal when what is
        // inside them differs.
        .frame(height: Theme.footerHeight)
        .background(.bar)
        // Drawn rather than left to the material. `.bar` over the sidebar's own
        // window background is the same shade in dark mode, so the edge it makes
        // in the chat column is invisible here — and the two bars are supposed
        // to show one line across the window.
        .overlay(alignment: .top) {
            Rectangle()
                .fill(.separator)
                .frame(height: 1)
        }
        .contentShape(Rectangle())
        .onTapGesture { model.selectUser(model.snapshot.ownClientId) }
        .contextMenu {
            Button("Change nickname…") {
                NotificationCenter.default.post(name: .renameNickname, object: nil)
            }
            Button("Copy identity") { model.copyIdentity() }
                .disabled(model.identity == nil)
        }
    }

    /// Your own status mark, the one a member row wears.
    ///
    /// It falls back to the plain player icon before the member list has
    /// arrived, because the footer is on screen from the first frame and an
    /// empty hole would look like a missing image.
    @ViewBuilder
    private var statusMark: some View {
        if let own = model.ownUser {
            MemberStatusBadge(member: own, size: 24)
        } else {
            PackIconView(icon: .playerOff, size: 24)
        }
    }

    /// A microphone or speaker switch.
    ///
    /// Transparent, unlike the toolbar's old plate: the pack's icons are drawn
    /// on transparent for a dark client, so a plate behind them only added a
    /// black box that hid the mark's own colours — and the red cross that
    /// carries "muted" was the one thing worth seeing.
    private func audioButton(icon: PackIcon, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            PackIconView(icon: icon, size: 18)
                .padding(3)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(help)
    }

    private var microphoneIcon: PackIcon {
        if !model.snapshot.inputHardwareEnabled { return .hardwareInputMuted }
        if model.isMicrophoneMuted { return .inputMuted }
        return .capture
    }

    private var speakerIcon: PackIcon {
        if !model.snapshot.outputHardwareEnabled { return .hardwareOutputMuted }
        if model.isSpeakerMuted { return .outputMuted }
        return .volume
    }

    private var microphoneHelp: String {
        if let problem = model.microphoneProblem { return problem }
        return model.isMicrophoneMuted ? "Unmute the microphone" : "Mute the microphone"
    }

    private var speakerHelp: String {
        model.isSpeakerMuted ? "Unmute the speaker" : "Mute the speaker"
    }
}
