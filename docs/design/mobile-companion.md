# Mobile companion: BenCode from a phone

Status: design, not built. Owner decisions are listed at the end.

## What it saves

Agents wait on the user: an approval, a question, a finished turn to look
at. Away from the Mac, a waiting agent sits idle until the user is back.
The companion lets the user see agents' state, answer an approval or a
question, and send a short reply from a phone, and pushes a notification
when something waits. It is a remote control: the Mac still runs every
agent and keeps every thread (principle 5, local-first).

Orca ships the same shape (iOS/Android beta): the paired desktop owns the
sessions; transport is its own relay (signed in) or a direct LAN /
Tailscale address (`ws://`/`wss://`, default port 6768); pairing by a
one-time code or QR that expires after 10 minutes, exchanged for a
per-phone device token; push on agent finished, agent needs input and
terminal bell.

## What exists today

- No network listener: `bencode app` is a Unix socket
  (`app_cli/server.rs`), the terminal host is local
  (`pty_host/`), machines are reached over SSH stdio
  (`docs/remote-access.md`: "no device tokens, ports or forwards").
- Everything the phone needs is already modelled on the app:
  `live_agents()` / `waiting_agents()` (state, Needs you),
  `pending_permission_for` + `answer_permission` (approvals),
  `send_bot_message` / `send_turn` (replies), the transcript blocks.
- Notifications: `announce_turn_finished` (macOS notifications).

## MVP scope

In: list of agents (project threads, Bots, habit runs) with status and
elapsed time; Needs you with Allow / Deny and question answers; a thread's
last exchanges (text only, `sessions.read`-sized pages); a reply to a
thread or a Bot; push on "needs you" and "finished".

Out of the MVP: starting new threads in a chosen project, diffs and
reviews, files, terminal, browser, attachments, Bots' settings, more than
one Mac per phone.

## Transport options

### A. LAN / Tailscale direct (recommended first)

BenCode listens on a port (off by default, Settings › Mobile) and the phone
connects over Wi-Fi or a Tailscale tailnet. No server of ours, nothing
leaves the user's network, no account. Works away from home only with
Tailscale (or a VPN). TLS: a self-signed certificate whose fingerprint is
pinned at pairing (shown in the QR), so `wss://` needs no CA.

### B. A relay we run

Mac and phone both dial out to a relay that forwards end-to-end-encrypted
frames. Works anywhere with no setup, but it is a service to run, pay for
and secure, it sees metadata (who, when, how much), and it conflicts with
"no token cost / nothing of its own" in spirit (principle 6) and with
local-first. Only worth it if the LAN/Tailscale version proves the feature.

### C. Push only (no control)

Send notifications (via a push provider) and nothing else. Smallest, but
the user still has to walk to the Mac to answer, which is what we want to
save.

## Push notifications

A phone app gets APNs/FCM pushes only from a server holding the app's push
key, so push always needs a small service, even with A. Keep it minimal: the
Mac sends `{device token, category, opaque id}` with no content (title,
project, command never leave the Mac); the phone opens the app, which
fetches the details over A. Alternative without any service: use the
user's own channel (ntfy, a Slack webhook) configured in Settings, with
the same no-content rule.

## Security

- Off by default; listening binds to the LAN / Tailscale interface the
  user picks, never `0.0.0.0` silently.
- Pairing: a QR with a one-time code (10 minutes, single use) and the TLS
  fingerprint; the exchange issues a per-device token stored in the
  Keychain on the Mac (hashed) and the phone's secure storage. Devices are
  listed in Settings with Revoke.
- Every request is checked against the device token; rate-limited; logs
  never contain tokens (as `GH_TOKEN` and the app token today).
- What a phone may do is narrower than the desktop: answer a pending
  request, reply, stop a turn. Never change permission modes, accounts,
  Computer Use, or run shell commands directly. Computer Use approvals stay
  on the Mac (a person must be at it).
- An approval answered from the phone is recorded in the transcript as
  answered remotely.
- The protocol is versioned like the others (`PROTOCOL_VERSION`); frames
  change meaning only with it.

## Client

- Native SwiftUI (iOS first) for push and Keychain; or a PWA served by
  BenCode itself over A (no store, no push on iOS without a service). The
  PWA is the cheapest way to test whether the feature is used.

## Where it touches the code

- New `src/mobile/`: listener (tokio on the harness runtime, not GPUI's
  executor), pairing, device store, JSON protocol; requests land on the UI
  thread as `bencode app` calls do (`mpsc` → `this.update`).
- `app/live_agents.rs`, `agent.rs`: a serialisable snapshot of agents and
  pending requests; a change feed (generation counter) so the phone polls
  or streams cheaply.
- Settings › Mobile: on/off, interface, paired devices, push channel.

## Estimate

| Step | Scope | Size |
|---|---|---|
| 1 | Listener + pairing + device tokens + read-only agent list, PWA client | 6–8 days |
| 2 | Approvals, questions, replies, stop; transcript pages | 5–6 days |
| 3 | Push via the user's own channel (ntfy / webhook), no content | 2–3 days |
| 4 | Native iOS app with APNs (needs a push service and an Apple account) | 3–4 weeks |
| 5 | Relay (option B), if A proves the feature | 3+ weeks plus running costs |

## Questions for the owner

1. Is LAN/Tailscale-only acceptable for the first version (no relay)?
2. PWA first, or straight to a native iOS app? Android at all?
3. For push: run a minimal push service, or only the user's own channel
   (ntfy / Slack)?
4. Which actions are allowed from the phone: approvals and replies only, or
   also stop / start a thread?
5. One Mac per phone, or several (home and work)?
6. Should a phone ever see diffs or file contents, or only text?
