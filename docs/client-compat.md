# Official client compatibility

Checked against a stock server (3.13.9) when a step fails. A step is only
"pass" when it works in the real client, not when the reply merely parses.

Clients: TeamSpeak 3 Client 3.6.2 and TeamSpeak 6 6.0.0-beta5.2. Server runs
with `RUST_LOG=info,litespeak_server=debug`, so every `C2S` / `S2C` command and
the error body is in the log.

## Files

Both clients, same server and channel:

- [x] File Browser opens on an empty channel
- [x] File Browser opens on a channel with files
- [x] Subfolder navigation and going back to `/`
- [x] Upload a small text file
- [ ] Upload a larger file (1 MiB)
- [x] Download a file
- [x] Rename a file
- [x] Delete a file
- [x] Create and delete a folder
- [ ] File Browser on a password-protected channel
- [ ] Upload a channel icon (`channeledit` icon)
- [ ] Upload an avatar (TS6 account dialog)

## Permissions and groups

- [x] Server group dialog opens and lists groups
- [x] Channel group dialog opens and lists groups
- [x] Group options / "Edit permissions" opens with rows
- [x] Create a server group
- [x] Create a channel group
- [x] Delete a group
- [ ] Assign a server group to a client
- [ ] Assign a channel group to a client
- [x] Toggle a permission and see it persist after reopening
- [ ] Channel admin dialog / needed subscribe power
- [ ] Privilege key and token management dialogs

## Client behaviour worth knowing

- The stock client batches permission edits into one command with several
  `|`-separated parts, e.g. `channelgroupaddperm cgid=7 continueonerror
  permid=149 permvalue=25|permid=148 permvalue=1|…`. Only the first part names
  the group; the rest carry just `permid`. The server has to apply every part or
  Apply looks like a no-op.
- In the Channel Groups tab, "Permissions of this group cannot be restricted by
  channelgroups or channels" (`b_client_skip_channelgroup_permissions`) is shown
  but the client does not send it for a channel group. A stock 3.13.9 behaves
  the same. Set it with the advanced permissions editor or ServerQuery.
- If a group holds permissions the simplified dialog does not show, Apply asks
  Keep or Remove. Remove deletes those permissions; Keep preserves them.

## Messages and administration (next batch)

- [ ] Ban list and ban/unban
- [ ] Complaint list and complaint
- [ ] Offline messages: send, list, mark read
- [ ] Poke and text message
- [ ] Channel edit dialog (codec, max clients, password, description)
- [ ] Server edit dialog

## Status

| Area | TS3 3.6.2 | TS6 beta5.2 | Notes |
| --- | --- | --- | --- |
| File browser | pass | not retested | empty, list, navigate, upload, download, rename, delete, mkdir/rmdir |
| Group dialogs | pass | not retested | lists, create, delete, options |
| Permission edit | pass | not retested | `|`-batched add/del now applies every part |
