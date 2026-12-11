# Baseus Bass BC1 — Packet Table

**Status: captured from the official app over SPP, implemented, and verified
on hardware over both SPP and BLE (2026-12-10).**

## Device identification

| Field | Value |
|---|---|
| Classic BT name | `Baseus Bass BC1` |
| Firmware | 1.0.13 (left and right) |
| Official app | `com.baseus.intelligent` 2.19.0 |
| BT profiles seen | Classic SPP (control, RFCOMM channel 1), A2DP, AVRCP, HFP, BLE GATT (control) |
| BLE control service | `53527aa4-…` — the BP1 family's service, under the LE name `Bass BC1` on a *different address* from the classic one (see below) |
| Control protocol | The plain `BA`/`AA` family ([bp1-pro-anc.md](bp1-pro-anc.md), [bowie-mc1.md](bowie-mc1.md)) |

The BC1 is an open-ear clip-on: there is no ANC/noise-control toggle in the
official app. What it offers instead is EQ presets (plus a Customizable EQ),
bass boost, 60 ms low-latency ("game") mode, find-my-earbuds, and remappable
button functions.

## BLE GATT endpoints

Identical to the BP1 Pro ANC (BlueZ attribute dump of the LE peripheral):

| Role | UUID |
|---|---|
| Service | `53527aa4-29f7-ae11-4e74-997334782568` |
| Write | `ee684b1a-1e9b-ed3e-ee55-f894667e92ac` |
| Notify | `654b749c-e37f-ae1f-ebab-40ca133e3690` |

The buds show up as **two** Bluetooth devices that are the same hardware:

- Classic: `Baseus Bass BC1` — bonded address, A2DP/HFP audio + SPP control
  (the official app's channel, RFCOMM channel 1).
- LE: `Bass BC1` — a different public address, unpaired, advertising the
  control service above. Its manufacturer data (key `0xBB41`) embeds the
  classic MAC bytes, linking the two halves.

The LE peripheral only advertises while no other control session is open
(the BP1 Ultra behaves the same way) — while classic is connected it
does not appear in scans at all, which is how the first BC1 capture led
to "SPP-only" conclusions on two separate occasions. The desktop app
prefers BLE (name-aware matching on the shared service, so an LE "Bass
BC1" is not claimed by the BP1 Pro entries) and falls back to the
bonded classic device over SPP on Linux when the LE peripheral is not
advertising but a classic session can be opened. Every frame below was
replayed over **both** transports on 2026-12-10; the bytes are identical.

Identification note: BC1-vs-BP1-Pro over BLE relies on the advertised
name arriving with the scan (BlueZ caches it after the first sighting,
so in practice it is stable). On a machine that has never seen the LE
peripheral, if the name has not arrived yet the service-only match can
claim the buds as a BP1 Pro for that first connection. A dump-based
fingerprint (`AA 53` bass state is BC1-only in the captures we have)
was considered but not implemented: there is no BP1 Pro status-dump
capture in the repo to prove the Pro never sends those frames, and
guessing in the other direction would misidentify real BP1 Pros.

## Using it with the desktop app

The buds serve **one control session** at a time, on either transport.
The official app auto-reconnects its SPP session whenever the buds
connect to the phone (its process does this without the app being
opened). While that session is active the LE peripheral stops
advertising and a PC SPP socket opens but never answers a frame — the
connection then drops after a few seconds. Verified on hardware
2026-12-10: with the phone's session active, PC SPP connects timed out
the identify step and the initial dump got no replies; the moment the
buds left the phone's session (put in the case, or phone Bluetooth
off), the desktop app connected over BLE and answered normally.

So while using the desktop app, force-stop the Baseus app on the phone
or switch the phone's Bluetooth off. For the SPP fallback the buds must
also already be paired with the computer.

## Source

HCI snoop log (FULL mode) from the owner's Android phone, taken while driving
the official app through the sequence in
[captures/bass-bc1-app-session.txt](captures/bass-bc1-app-session.txt)
(sanitised; the raw `btsnoop_hci.log` is not committed). The RFCOMM payloads
were extracted from the log's ACL/L2CAP traffic. Every write frame was then
replayed from a Linux PC against the same physical unit over SPP and over
BLE GATT: the buds acked each one (`AA 54 01`, `AA 24 01`, `AA 31 01`,
`AA 10 01`) and a final status dump confirmed the resulting state.

## Frames

Same envelope as the BP1 Pro ANC: `BA <cmd> <payload>` app → buds,
`AA <cmd> <payload>` buds → app, no length or CRC. Over SPP the buds push a
battery report right after the RFCOMM connection opens.

### Identical to the BP1 Pro ANC / Bowie MC1

| Frame | Meaning |
|---|---|
| `BA 02` → `AA 02 <L%> 00 <R%> 01` | Battery query / report (`AA 02 64 00 64 01`). A seated bud reports `00` % |
| `BA 24 01` / `BA 24 00` → `AA 24 01` | Low-latency on / off: flat ack. Unlike the MC1, no `AA 23` state follows — read it via the status dump |
| `BA 10 00 01` / `BA 10 00 00` → `AA 10 01` | Find left: start / stop |
| `BA 10 01 01` / `BA 10 01 00` → `AA 10 01` | Find right: start / stop |
| `BA 42` → `AA 42 <preset>` | EQ preset query (also in the dump) |
| `BA 3B` | Sent by the app after status bursts; no reply. Not needed |

### Status dump

`BA 01` makes the buds send their whole state in one burst (order as captured):

```
AA 02 64 00 64 01      battery L/R
AA 19 01 10 0D 10 0D   firmware: L 1.0.13, R 1.0.13
AA 42 00               EQ preset 0 (see below for the 30/42 relationship)
AA 21 00 03 03         gesture slot 0: left 03, right 03
AA 53 01               bass boost on
AA 30 65               active EQ index 0x65 = Customizable EQ
AA 23 00               low latency off
```

### EQ presets

Like the MC1, the app sends the preset id followed by a filter table
(`BA 31 <id> <table…>`, 8-byte filter entries) and the buds ack `AA 31 01`.
Full frames are in the capture file and in
`crates/baseus-protocol/src/models/bass_bc1.rs`. Presets in the order the
owner tapped them (top-to-bottom, left-to-right in the app):

| Preset | Id | Frame length |
|---|---|---|
| Baseus Classic | `00` | 51 bytes |
| Hi-Fi Live | `03` | 59 bytes |
| Jazz | `07` | 59 bytes |
| Treble Boost | `09` | 59 bytes |
| Acoustic | `0A` | 67 bytes |
| Rock Classic | `0B` | 59 bytes |

The app also offers **Customizable** EQ (custom sliders). No custom-curve
frame was captured; the active-index report (`30`, below) shows `65` while it
is active.

**EQ state — opcodes `30` and `42`.** Both report a preset id, and they
disagreed in exactly one situation in the capture:

- At the start (Customizable EQ active, set before the session):
  dump gave `AA 42 00` **and** `AA 30 65`.
- After selecting Baseus Classic: `BA 42` → `AA 42 00`, `BA 30` → `AA 30 00`.

This matches the BP1 Ultra's semantics where `30 IDX` is the active EQ index
(`65` = custom) — so this implementation treats `30` as the active index and
`42` as the (base) preset query, and decodes both to the same event. The dump
order (42 before 30) ends on the active index.

### Bass boost

On/off only, same flat-ack pattern as low latency. The buds do **not** push
the `53` state after a toggle on the BC1 (the MC1 does); read it via the dump.

| Action | Sent | Ack |
|---|---|---|
| Off | `BA 54 00` | `AA 54 01` |
| On | `BA 54 01` | `AA 54 01` |

State: `AA 53 01` / `AA 53 00` (dump only).

### Gestures / button functions

`BA 21 <slot>` queries a slot, answered by `AA 21 <slot> <left> <right>`.
`BA 22 <slot> <left> <right>` sets it (`FF` = leave that bud unchanged),
acked with `AA 22 01`. Slots seen: `00` → `03/03`, `01` → `02/02`,
`02` → `0C/0B`, `03` → `01/01`. Slot 3 is single-tap (confirmed by changing
the left bud's single-tap function play/pause → empty → play/pause:
`BA 22 03 00 FF` then `BA 22 03 01 FF`); function `01` = play/pause,
`00` = empty. The other slots/functions were not mapped (the app's labels
would be needed), and the desktop app has no gesture editor yet.

### Case behaviour

Unlike the BP1 family, the BC1 never sent a case-battery frame (`AA 27`) in
this capture — not in the dump, and not when the buds were put in the case:

```
AA 12 <MAC reversed> 00 00 00 00 00 00 01   (identity, on seating a bud)
AA 02 64 00 00 01                           (a bud in the case reports 0 %)
```

Closing the case disconnects the buds; opening the lid produces **no frames
and no reconnect** — the link only comes back when a bud is taken out.
Whether `AA 27` exists at all on this model (e.g. while the case charges)
is unknown; the decoder handles it with the family layout if it ever arrives.

### Firmware

`BA 19` → `AA 19 01 10 0D 10 0D`: `01` (meaning unknown), then per bud a
major/minor nibble byte and a patch byte — 1.0.13 / 1.0.13.

## Unknown

- `BA 36` → `AA 36 01`: seen once after a firmware query; part of the app's
  polling. Meaning unknown (also present in the MC1 dump).
- `BA 44`, `BA 6A`: sent by the app with no reply (app keeps sending `6A`
  while a page is open — possibly a keepalive).
- `AA 80`-family case events: none observed on the BC1.
- The Customizable EQ curve format (presumably `BA 31 65 <table…>` with
  slider-derived gains, as on the BP1 Ultra) was not captured.
