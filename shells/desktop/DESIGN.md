# LiteSpeak Desktop — design direction

A desktop voice client for people who live in one server: guilds, clans, mod
crews. It runs at night beside a game, so the screen must be quiet at a glance
and decisive under the hand. The reference is a radio operator's console, not a
dashboard: a few hard surfaces, one warm signal colour, and a permanent talk
strip at the bottom.

## Tokens

| role | value | use |
|---|---|---|
| ink | `#0B1216` | window base |
| panel | `#101B20` | channel rail |
| panel-2 | `#142228` | chat field / presence rail |
| bone | `#E7E0D2` | primary text |
| muted | `#8F9B96` | secondary text, timestamps |
| brass | `#C8A24A` | current channel, focus, brand rule |
| coral | `#E0634B` | talking, mute, destructive |
| sage | `#83A39A` | connected / away |

One accent carries selection and focus: brass. Coral only means "voice" or
"danger". No gradients, no glass, no card shadows.

## Type

- **Avenir Next** for the interface. Strong at small sizes, humanist enough to
  keep a 13 px member list from feeling like a terminal log.
- **Menlo** for timestamps, server addresses and the small technical counts.
- Scale: wordmark 54, server 22, section 13, body 14, meta 11.
- Sentence case throughout. Labels are not shouted.

## Layout

```
┌──────────────────────────────────────────────────────────────────────┐
│ brand  ·  server name / address        signal bars  ·  connected     │ 64
├───────────────┬──────────────────────────────────┬───────────────────┤
│ CHANNELS      │  # general                       │ IN THE ROOM       │
│  general      │  ─────────────────────────────   │  ● Schallophy     │
│  ops          │  chat lines, names left, time    │  ● MUTECZ         │
│   └ raid      │  right in Menlo                  │                   │
│  music        │                                  │  channel topic    │
│               │  ─────────────────────────────   │                   │
│               │  message input                   │                   │
├───────────────┴──────────────────────────────────┴───────────────────┤
│  MIC  LIVE   Schallophy · general          speaker  ·  leave          │ 88
└──────────────────────────────────────────────────────────────────────┘
```

- Channel rail 312 px, fixed. Depth is shown by a vertical brass rule and
  indentation, not by nested cards. Current channel gets a brass marker on the
  left edge and a warm title.
- Centre column is a working log, not a marketing hero: channel name and topic
  at top, chat lines below, composer pinned to the bottom.
- Right rail is the room, not a duplicate of the member list: the people in
  the selected channel, their mute/away marks, and the channel topic.
- The talk strip is the only elevated surface: full width, a brass live wire
  along the top, mic state on the left, speaker on the right. The rest of the
  window is flat.

## Window chrome

No system titlebar. The traffic lights sit in the content's top-left corner,
over the ink surface, and both headers clear 96 px so nothing crowds them.
Close, minimise and zoom keep their native shapes; the interface does not
redraw them.

## Connect screen

The first frame is a title spread, not a login card: a large `LiteSpeak` on the
left, a thin brass rule descending from the wordmark, and a narrow form aligned
to the right edge of the content grid. No box around the form, no illustration.
The only movement is the signal bars settling when the socket opens.

## Principles

1. Dense, but never busy: every line earns its place.
2. Square corners and hairline rules do the structural work; shadows do not.
3. Brass is scarce enough that it means "here"; coral is rarer still.
4. The talk strip never moves and never hides behind a sheet.
5. The desktop shell is a second consumer of the core, not a copy of the
   phone UI: more columns, more information, fewer taps.

## Deliberately avoided

Cream + serif startup landing pages, near-black + acid-green gamer chrome,
identical rounded cards for every section, all-caps eyebrow labels, and
gradient decoration. Those read as defaults; this client is a tool, so it gets
a tool's visual language.
