# Testing

How this crate is checked, and the traps that have already produced passing tests
that verified nothing. Read this before adding a test that asserts something is
*absent*.

## The layers

| Layer | What it can prove | Runs |
|---|---|---|
| unit tests in `src/` | the bytes a command writes, the fields a message fills | always |
| contract tests in `tests/` (`events`, `protocol_coverage`, `snapshot_coverage`, `account_*`) | the declarations, the docs and the code agree | always |
| `live_*.rs` | a real server understands what this crate sends | `--ignored`, needs a server |

Everything offline asserts what *this side* produces. Only a live server can say
whether the other side accepted it. When the two disagree, the offline test is
usually the one that is wrong about the protocol, not the server.

## The empty assertion

The most expensive mistake in this repository has been a test that passes because
the signal it checks can never arrive. It looks like a safety check and is not
one.

The concrete case: `a_snapshot_round_trips` ran `serversnapshotdeploy` and
asserted that no `command_error` came back.

```rust
let refused = deployed.iter().filter(|e| e.kind == "command_error");
assert!(refused.is_empty(), "the server refused the snapshot body");
```

The command was refused every time. The refusal was invisible, because a
fire-and-forget command answers `-> void`: the error packet carries no
`return_code`, tsclientlib turns it into a message event, and `handle_message`
had no arm for it, so it was dropped. `refused` was therefore always empty, the
assertion always true, and the test name — *round trips* — described something
that never happened.

When that arm was added, four tests that had been green turned red at once. None
was a regression: each had been reporting success on a channel that carried
nothing.

### The shapes it takes

| Shape | Why it cannot fail |
|---|---|
| asserts nothing bad happened | when the bad news has no path to the test, the collection is always empty |
| restates the implementation | a hardcoded expected value that was copied from the code drifts with it |
| skips unconditionally | any outcome ends in `println!("skipped")` and a return |
| asserts only that parsing succeeded | a parse that succeeds into an empty struct is indistinguishable from a correct one |

The last one is a real case too: `ServerInfo` was declared with `attributes=[]`,
so its reply parsed cleanly into a struct with nothing in it. A parse that
succeeds and yields nothing is worse than one that fails.

## How to tell a real assertion from an empty one

Break the thing under test and confirm the test goes red. If it does not, the
assertion is empty regardless of how specific it looks.

This is cheap and has already caught one: `handshake_contract.rs` asserts that
every attribute `InitServer` declares required appears in a captured reply. Making
`virtualserver_filebase` required again fails it by name:

```
3.11.0 does not send these attributes declared required: ["virtualserver_filebase"]
```

That test was written by first making it fail, then fixing the declaration.

## When a lot of tests go red after one change

Read the failure messages before assuming the change broke something. If they say
"the server refused", "insufficient permission", or "not understood" — things that
were previously invisible — the tests were green on a channel that carried
nothing, and the change just connected the channel.

A change that fixes an observation path and produces **no** new failures is the
suspicious one: it means nothing was checking that path.

## Live tests

`live_commands`, `live_parallel`, `live_delete` and `live_server` are `#[ignore]`d
and need `LITESPEAK_TEST_SERVER`. Write ones are additionally gated on
`LITESPEAK_TEST_DESTRUCTIVE=1`, because they create channels, groups, tokens and
bans.

Rules that came out of using them:

* **One connection per command.** A shared connection interleaves its event
  stream, and there is no way to say which answer belongs to which command.
  Successes now carry `command_ok`, so a command returns as soon as its own
  acknowledgement arrives instead of waiting out a window — 39 write commands
  went from 190 s to 28 s.
* **Ask the server, do not trust the book.** A delete is told to the book
  directly, so the connection that performed it agrees with itself. Verify with a
  connection that never deleted anything.
* **Clean by name, not by a remembered id.** A list of ids recorded per worker
  came out with twelve entries for four workers, two repeated and one worker's
  three missing; every omission was an object left behind. Read the server's own
  list and delete what carries the run's prefix.
* **A reply has to fit what the client can reassemble.** A reply is delivered as
  UDP fragments and the client stops at 40 KiB (`MAX_FRAGMENTS_LENGTH`), and that
  error is fatal to the connection. A list that grows with the fixture —
  `clientdblist` is one row per identity the server has ever seen — will pass
  that limit after a few dozen runs. The server now pages `clientdblist` and caps
  an unpaged reply, so the reply is always deliverable; `tools/live-server-clean.py`
  still resets the fixture, but a reused server no longer turns a growing list
  into a dropped connection.

  Two shapes were *also* wrong regardless of size and are now fixed: `banlist`
  wrote `count` as its own `|`-part (the parser then saw a row with no `banid`
  and dropped the whole list), and a name-only ban wrote an empty `ip` (a required
  `IpAddr`, so one such ban made the list unparseable). Both are pinned by
  `tests/reply_contract.rs`, which parses every reply with the client's own
  parser.

## What is verified, and what is not

Being explicit about the gaps is part of the method, not an admission.

Every command that takes required arguments now has a behavioural test in
`crates/server/tests/command_behaviour.rs`: a valid argument set is built from a
seeded world, and the test asserts either the data the command promises or the
state change it makes. A handler that answers `ok` without doing the work, or one
that only ever reports `missing required parameter`, fails there — both were
checked by replacing `channeledit` with each kind of stub.

The three commands that used to be "offline only" are exercised for real, against
a scratch target so the effect is observable without destroying anything that
matters:

* `perm_reset` — a group is added first and must be gone afterwards.
* `server_delete` — a second server in a registry is deleted; the server under
  test is untouched.
* `server_process_stop` — the shutdown flag the binary watches must be raised.

`talk_power_request` is answered two ways, and both are now proven:

* **This server.** The client sends it as `clientupdate` with
  `client_talk_request@clientupdate` (not `client_is_talker` — they are different
  fields). `clientupdate` stores the flag and the message, `clientinfo` /
  `clientinfolist` report them, and the reply echoes them. The wire path is
  covered end to end by `tests/live_world.rs::a_real_client_talk_power_request_is_accepted`:
  a real client sends the shell-facing `talk_power_request`, and the server's
  stored client must show the flag and the message. Breaking the field name in
  the server makes that test fail, so it is testing the wire form and not just
  the storage.
* **A real 3.13.9 server.** `tests/probe_talk_power.rs` connects the same client
  to `127.0.0.1:9987` and sends the request. The answer is
  `error id=1538 msg=invalid parameter`. A control — the same `clientupdate` with
  `client_recording=1` — is accepted on the same connection, so the refusal is
  the talk-power field and not the command, the transport, or the account.

So the *request field* is correct for this server and rejected by 3.13.9. That
part is a fact about 3.13.9's `clientupdate` parser, not about whether talk power
exists as a feature — 3.13.9 gates speaking on `i_client_talk_power` and grants it
through `clientedit`, and this server does the same.

The talk-power *feature* was, until recently, half implemented here, and saying
"nothing is unimplemented" was wrong:

* `client.talk_power` was a hard-coded 75 and never resolved from
  `i_client_talk_power`, so a channel asking for more than 75 turned away an
  admin. It is now resolved from the permission sources and recomputed on every
  group, channel-group, grant or channel change (`State::refresh_talk_power`).
* A client could set `client_is_talker` on itself through `clientupdate`, and
  `client_is_priority_speaker` with no permission at all — both are privilege
  escalation. `clientupdate` no longer writes `is_talker`; the grant is
  `clientedit`, gated on `i_client_talk_power`, and priority speaker needs
  `b_client_is_priority_speaker`.
* `channel_needed_talk_power` could be raised by anyone; it now needs
  `b_channel_modify_needed_talk_power` on both create and edit.
* `is_talker` had no effect on audio. A priority speaker and a granted talker are
  now exempt from `min_clients_in_channel_before_forced_silence`, which is what
  those flags are for.

Each is pinned by a test in `commands.rs`, and reverting the resolution to the
fixed 75 makes `talk_power_comes_from_the_permission_not_a_fixed_number` fail.

### Permissions: the gate has to name the permission

The first attempt at a permission audit counted *commands that reached a
handler*, which is not the same thing as *permissions that are enforced*. It
reported 154 handled commands and 23 gated ones and read as "done"; in fact only
27 of the 249 permissions were consulted anywhere, `serveredit` checked one
permission for every field it could change, and no command compared an invoker's
power against a target's. A guest could kick an admin.

`tests/permission_matrix.rs` is the answer to that class of false pass. Each case
removes exactly one permission from every source the caller has, expects the
command to be refused with `failed_permid=<that one>`, then puts it back and
expects the same command to succeed. Removing only the Admin group copy is not
enough: the Guest group holds some of the same permissions, and a check that only
stripped one source would leave the permission resolvable and the test green for
the wrong reason.

A needed-power case has to do more than the others: the command's own gate runs
first, so a caller that lacks `i_client_complain_power` is refused by that before
the target's needed power is ever consulted. Those cases grant the caller the
command-level power explicitly, leaving the target's needed power as the only
thing that can refuse — otherwise deleting the needed-power check would leave the
test green, which is exactly the false pass this file exists to prevent.

`every_gated_command_has_a_matrix_case` parses `required_permission` out of
`commands.rs` and fails if a gated command has no case in the list. Adding a gate
without a test turns it red by name (`["channelfind"]`, for example).

Two things had to be got right before those tests meant anything:

* **`i_*_power` are thresholds, not booleans.** A `>= 1` pre-check on
  `i_client_kick_from_server_power` refuses a guest (correct, power 0) but also
  refuses a legitimate kick of a weaker client. The comparison belongs in the
  handler, against the target's `i_client_needed_*_power`, and it is **equal or
  greater** — the server's own `permissiondoc.txt` says so, and a live 3.13.9
  confirms an admin (75) kicks another admin (needed 75). An earlier version used
  strict `>`, which was wrong; `tests/probe_power_rules.rs` records the real
  server's answers and is what caught it. A guest is kept out by the needed side
  (its floor is 25), not by making the comparison strict.
* **File transfer also needs the power to be granted.** A stock guest resolves
  `i_ft_file_upload_power` to 0 and a real 3.13.9 refuses it an upload even
  though the needed power is 0, so `ft_gate` requires power `>= 1` as well as
  `>= needed`.
* **Not every command is gated on a stock server.** Gating the connect-time
  reads because the query docs name a permission for them looked correct and
  broke nothing in the offline tests, because this server's client does not send
  them on connect — but a desktop client does. `tests/probe_guest_reads.rs`
  settles it by asking a real 3.13.9: it answers `client_list`, `channel_list`,
  `server_info`, `client_db_list`, `ban_list`, `complain_list` and `version` to
  an anonymous client, and refuses `host_info` / `instance_info`. The server
  matches that split, and `tests/fresh_join_reads.rs` proves a real client can
  still join and populate its tree.

The lesson is the same one as the talk-power section: "the command has a handler"
and "the rule is enforced" are different claims, and only the second is worth
testing. A test that cannot be made to fail by deleting the code is not testing
the code.

### The audit is a tool, not a claim

`tools/server-soak.py` starts the release binary, drives repeated query
login/disconnect cycles and reports RSS/file-descriptor growth. A 200-cycle run
stays at 16 descriptors and grows RSS from 4.7 to 5.4 MiB; it is a smoke soak,
not the multi-day release soak.

`tools/permission-audit.py` is what makes "how much of the permission table is
enforced" a number instead of an impression. It lists every permission in
`Permissions.csv` and every one the server consults. Run it before claiming
completeness; it reported 27 of 249 at the start of this work and 159 of 248 now,
and the 89 that remain are grouped and justified in `docs/server.md`.

Two traps in the audit itself:

* **A `known::` constant is not a check.** The first version counted constants
  declared in `perm.rs`, which is why it reported "only 1 unused" while 107
  permissions were never compared. The tool skips `perm.rs` and
  `permissions.rs` for exactly this reason.
* **The Grant-Power family is not in the CSV.** `i_needed_modify_power_<name>`
  exists in a real server but has no row in the vendored table, so no `permid`.
  A permission audit that reads only the CSV will never mention it, and that was
  the largest hole: any client could hand out any permission it held. It is
  stored under `GRANT_POWER_BASE + permid` and checked by `grant_refusal`.

Isolating a needed-power case takes more than removing a permission. The
command-level gate runs first, so a test that strips `i_client_complain_power`
is refused by that and never reaches the target's needed power — deleting the
needed-power check would leave it green. Those cases grant the caller the
command-level power first, then raise the *target's* floor, so the floor is the
only thing that can refuse. The same applies to the grant-power rules: rule 5
(the Grant-Power ceiling) refuses a positive value that rule 1 would also refuse,
so the rule-1 case grants a value of 0, which only "you hold no Grant-Power" can
reject.

## Transport boundaries

Upstream's client declaration table was written partly from the ServerQuery
documentation, so a few entries are query commands in the client section. A
client connection is answered `invalid client type` for those. This has produced
two wrappers that could never work:

* `serversnapshotdeploy` — removed. The same body deploys fine over ServerQuery,
  so the encoding was right and the transport was not.
* `servernotifyregister` (`notify_register`) — removed. The client protocol has no
  `clientnotifyregister`; probing it gets no answer at all.

The other `# TODO` entries in that section were probed on 3.13.9 and *are* client
commands: `permreset`, `servercreate`, `serverdelete`, `serverstart`, `serverstop`
and `serverprocessstop` each answer a permission refusal rather than a transport
one. So the mark is upstream's uncertainty about the field sets, not about the
transport.

## Fixture rules that are not obvious

* A permission can be set by name over ServerQuery but not over the client
  protocol: `channeladdperm permsid=…` works from a query connection and the same
  command from a client is refused with `invalid permission ID`.
* `perm_list` reports `permid=0`, so a client cannot learn numeric ids from it;
  `permidgetbyname` needs instance permissions a virtual-server admin does not
  have.
* The client's `channel_unsubscribe_all` is not inert: its bookkeeping drops
  every member it knew from those channels, itself included, because a channel it
  no longer subscribes to is a channel it stops tracking. A parallel suite that
  ran it mid-list emptied the member list for every case after it, which then
  failed for "no own client row" — a test-ordering bug, not a server defect. It
  runs last.
* `set_input_muted` / `set_output_muted` only produce a book event on a *change*.
  The test client connects with `start_muted: true` (input only), so a case must
  ask for the transition — `false` for input, `true` for output — or it waits out
  the ceiling for an event that cannot fire.
* A large reply is not a protocol limit to design around any more: `clientdblist`
  pages, and an unpaged reply is capped, so no single reply can exceed what the
  client reassembles. See the fixture note above.
