import SwiftUI

/// The files of a channel: browse, download, upload.
///
/// A panel in the chat column rather than a sheet, because a voice client is
/// often left open while something transfers and the progress is the only
/// thing worth watching. A modal would put that behind a window the user has
/// to keep open and look at.
struct FilesPanel: View {
    @EnvironmentObject private var model: SessionModel

    /// The file being renamed, when a rename is in progress.
    @State private var renamingBox: FilesPanel.IdentifiedFile?

    /// A file entry that can carry its own identity, for the sheet.
    ///
    /// `sheet(item:)` needs an `Identifiable`; a `FileEntry` identifies itself
    /// by where it is, which is a string and not the entry itself, so the
    /// sheet gets a box instead.
    private struct IdentifiedFile: Identifiable {
        let entry: FileEntry
        var id: String { entry.id }
    }
    /// The name of the directory being created.
    @State private var isCreatingDirectory = false
    /// The file chosen for upload, before it is sent.
    @State private var uploadTarget: URL?

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            content
            Divider()
            footer
        }
        .background(Color(nsColor: .controlBackgroundColor))
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(channelTitle)
                    .font(.headline)
                    .lineLimit(1)

                if model.visibleFiles.isEmpty {
                    Text(model.filesPath)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.head)
                } else {
                    Text("\(fileCount) files")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Spacer()

            if model.filesPath != "/" {
                Button {
                    model.goUpInFiles()
                } label: {
                    Image(systemName: "arrow.up")
                }
                .help("Up one level")
            }

            Button {
                model.listFiles()
            } label: {
                Image(systemName: "arrow.clockwise")
            }
            .disabled(model.isListingFiles)
            .help("Refresh")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var channelTitle: String {
        guard let channelID = model.visibleFilesChannelID,
              let channel = model.snapshot.channel(channelID)
        else { return "Files" }
        return channel.name
    }

    private var fileCount: Int {
        model.visibleFiles.filter(\.isFile).count
    }

    // MARK: - Content

    @ViewBuilder
    private var content: some View {
        if model.visibleFiles.isEmpty {
            emptyState
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(model.visibleFiles) { file in
                        FileRow(
                            file: file,
                            canDownload: model.canDownloadFiles,
                            onOpen: { model.openDirectory(file) },
                            onDownload: { model.download(file) },
                            onRename: { renamingBox = IdentifiedFile(entry: file) },
                            onDelete: { model.delete(file) }
                        )
                    }
                }
            }
        }
    }

    private var emptyState: some View {
        VStack(spacing: 6) {
            if model.isListingFiles {
                ProgressView()
                    .controlSize(.small)
                Text("Loading…")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                Image(systemName: "folder")
                    .font(.title2)
                    .foregroundStyle(.tertiary)
                Text(emptyMessage)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
        }
        .padding(20)
    }

    /// Why the list is empty, in one line.
    ///
    /// The order matters: a channel the user may not upload into says so
    /// before it says "upload a file", because the button is disabled and the
    /// reason is not obvious otherwise.
    private var emptyMessage: String {
        guard model.visibleFilesChannelID != nil else {
            return "Join a channel to see its files."
        }
        if !model.canUploadFiles {
            return "You do not have upload permission in this channel."
        }
        if !model.isOnline {
            return "Connect to see the files."
        }
        return "This channel has no files yet."
    }

    // MARK: - Footer

    private var footer: some View {
        VStack(spacing: 8) {
            if !model.transfers.isEmpty {
                transfersList
            }

            HStack(spacing: 8) {
                Button {
                    isCreatingDirectory = true
                } label: {
                    Label("New folder", systemImage: "folder.badge.plus")
                }
                .controlSize(.small)
                .disabled(!model.canUploadFiles)

                Spacer()

                Button {
                    chooseUploadTarget()
                } label: {
                    Label("Upload", systemImage: "square.and.arrow.up")
                }
                .controlSize(.small)
                .disabled(!model.canUploadFiles)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var transfersList: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(model.transfers) { transfer in
                TransferRow(transfer: transfer)
            }
        }
    }

    /// Asks for the file to upload.
    ///
    /// An open panel rather than a sheet: the upload is one action and the
    /// panel is where the file will appear afterwards, so a separate window
    /// would only get in the way.
    private func chooseUploadTarget() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.message = "Choose a file to upload"
        if panel.runModal() == .OK, let url = panel.url {
            uploadTarget = url
            model.upload(localPath: url.path)
            uploadTarget = nil
        }
    }

    // MARK: - Sheets

}

/// One file or directory.
private struct FileRow: View {
    let file: FileEntry
    let canDownload: Bool
    let onOpen: () -> Void
    let onDownload: () -> Void
    let onRename: () -> Void
    let onDelete: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: file.isFile ? "doc" : "folder")
                .foregroundStyle(file.isFile ? Color.secondary : Color.accentColor)
                .frame(width: 18)

            VStack(alignment: .leading, spacing: 1) {
                Text(file.name)
                    .lineLimit(1)
                    .truncationMode(.middle)

                if file.isFile {
                    Text(file.sizeText)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Spacer()

            if file.isFile {
                Button(action: onDownload) {
                    Image(systemName: "arrow.down.circle")
                }
                .buttonStyle(.plain)
                .disabled(!canDownload)
                .help(canDownload ? "Download" : "You cannot download files here")
            }

            Menu {
                Button("Rename", action: onRename)
                Button("Delete", role: .destructive, action: onDelete)
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .contentShape(Rectangle())
        .onTapGesture {
            if file.isFile {
                onDownload()
            } else {
                onOpen()
            }
        }
    }
}

/// A transfer in flight.
private struct TransferRow: View {
    let transfer: Transfer

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: transfer.direction == .upload ? "arrow.up.circle" : "arrow.down.circle")
                .foregroundStyle(.secondary)

            Text(transfer.name)
                .font(.caption)
                .lineLimit(1)
                .truncationMode(.middle)

            Spacer()

            if let error = transfer.error {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .lineLimit(1)
            } else if transfer.fraction != nil {
                ProgressView(value: transfer.fraction ?? 0)
                    .progressViewStyle(.linear)
                    .frame(width: 90)
            } else {
                Text("…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }
}
