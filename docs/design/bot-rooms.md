# Bot rooms: several Bots in one conversation

Status: design, not built. Owner decisions are listed at the end.

## What it saves

Today a request that needs two Bots (the Reviewer reads a pull request, the
Release manager decides whether it can ship) is two conversations: the user
copies one Bot's answer into the other's chat and carries the context by
hand. A room puts both Bots in one thread, so the user asks once, sees the
hand-off, and steers either Bot without switching chats (principle 2: many
agents, one person).

Orca has the same thing as "bot groups": several bots, from this computer
and paired ones, in one room; a bot speaks when it is mentioned with `@`;
no turn-taking scheduler. That is the floor this design starts from.

## How a Bot's conversation works now (what a room must fit)

- A Bot is one row on the roster (`settings.json`, `bots`) with one
  conversation: a session row in the home folder (`Bot::session_id`), never
  a tab or a project (`leave_bot_view`).
- Each turn spawns the Bot's harness once (`harness::spawn`), resuming the
  Bot's own provider session. The soul and `<memory>` block ride ahead of
  the message only when that provider session lacks their version
  (`plan_context`, `Handed`), recorded when the turn ends.
- `bencode app` gives the turn a token tied to the conversation
  (`app_calls.rs`, `Caller { session, bot, own }`); the token works only
  while a turn of it runs.
- Habits, the board, artifacts and launched sessions all hang off the
  Bot id and its conversation id.

So a Bot's identity is (roster entry, files, provider session); its
transcript is one session row. A room has to share a transcript without
sharing provider sessions.

## Options

### A. A room is a session row of its own; each Bot keeps its provider session (recommended)

- New `rooms` list in `settings.json` (`{ id, name, members: [bot ids],
  session_id }`), the room's transcript a session row in the home folder,
  marked like a Bot's chat (`runtime_mode`, never a tab).
- A user message addresses members with `@Name` (none: the room's default
  member, or every member in turn; owner decision). For each addressed Bot
  BenCode runs one turn of that Bot's own harness, with its own provider
  session for this room (`Handed` keyed by `(bot, room)`), and a
  `<room>` brief: the members, and the room's messages since this Bot last
  spoke (as `<while_you_were_away>` does for habit posts, capped).
- Each reply is an assistant block with `extra.roomSpeaker = botId` (a new
  block extra; roles stay MonoCode's), drawn with that Bot's figure and
  name.
- `bencode app` in a room turn: the token names `(room, bot)`; `soul.*`,
  `memory.*`, `habits.*` and `board.*` act on the speaking Bot. A new
  `room.mention {"bot":"Name","message":"..."}` lets one Bot hand the next
  message to another (queued, not nested: one turn at a time per room).

Cost: every addressed Bot pays its own context; a two-Bot exchange is two
turns. Nothing is shared between provider sessions, so a Bot's soul and
memory never leak into another's context.

### B. One provider session plays every member

One harness turn is told "you are Ada and Pip"; replies are split by
speaker tags. Cheapest in tokens, but it mixes souls and memories in one
context, cannot use two harnesses (a Claude Bot with a Codex Bot), and a
Bot's memory writes would be ambiguous. Rejected.

### C. No room: cross-posting between Bots' chats

`room.mention` posts into the other Bot's own chat and its reply comes
back as a card. Smallest change (no new transcript), but the user still
reads two chats, which is what rooms are meant to save. Worth keeping as
the first step (below) because it reuses everything.

## Turn-taking and limits

- One turn at a time per room; addressed Bots answer in mention order.
- A Bot-to-Bot hand-off (`room.mention`) counts against a per-message
  budget (proposed 4 Bot turns per user message) so two Bots cannot loop;
  past it the room stops and says so.
- Approvals and questions from any member go through the room's chat and
  the Agents section / Needs you, as a Bot's own chat does now.
- Usage: each turn runs on the speaking Bot's account
  (`provider_account_id`), shown per message.

## Where it touches the code

- `bots.rs`: `Room` model, roster in `settings.json` (unknown keys round-trip).
- `app/bots.rs`, new `app/rooms.rs`: open/create/delete, the per-member
  turn loop, `Handed` per `(bot, room)`.
- `app/app_calls.rs`: `Caller` gains the room; `room.*` actions; CLI help.
- `ui/bots.rs`, `ui/transcript/bot.rs`: speaker figure/name per reply;
  `@` completion in the Bot composer; the rail's Bots section lists rooms.
- `live_agents.rs`: a room is one entry, named after the room.

## Estimate

| Step | Scope | Size |
|---|---|---|
| 1 | C: `room.mention` cross-post between two Bots' chats, reply as a card | 3–4 days |
| 2 | A: room model, transcript, `@` addressing, per-member turns, speaker drawing | 8–10 days |
| 3 | Bot-to-Bot hand-off with budget, `bencode app` in rooms, Agents / Needs you | 4–5 days |
| 4 | Rooms with Bots on a paired machine (needs the host to run Bots) | later, 2+ weeks |

## Questions for the owner

1. Is a room worth building before Mission Control / the permission inbox
   (both P0 in `PARITY-BACKLOG.md`)?
2. A message with no `@`: the room's default Bot, every member, or a
   prompt to pick?
3. May Bots address each other on their own (`room.mention`), and with what
   budget per user message?
4. Should a room have habits of its own, or only its members' (posting in
   their own chats)?
5. Do we start with step 1 (cross-posting) and decide on step 2 after
   using it?
