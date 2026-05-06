# Feishu/Lark Bot Architecture

Status: research and architecture only for v0.8.15 / #757. No runtime code is
implemented here.

## Goal

Expose DeepSeek TUI as a Feishu/Lark chat participant without creating a new
agent backend. The bot is a thin transport adapter over the existing local
runtime:

- `runtime_api.rs` owns the HTTP/SSE surface.
- `runtime_threads.rs` owns durable threads, turns, replayable event sequences,
  steering, interrupt, and compaction.
- `task_manager.rs` owns persisted asynchronous tasks for long-running work.

Feishu/Lark becomes another frontend beside the TUI.

## Source Notes

- The official Node SDK exists specifically to wrap token maintenance, request
  signing, event encryption/decryption, and typed Open Platform calls:
  <https://github.com/larksuite/node-sdk>.
- Message receive events are represented by the official Java SDK model
  `P2MessageReceiveV1`:
  <https://larksuite.github.io/oapi-sdk-java/com/lark/oapi/service/im/v1/model/P2MessageReceiveV1.html>.
- The IM message API supports send/create, reply, update, delete, history, and
  resource operations. The Rust `open-lark` docs mirror the official IM v1
  endpoints and link back to Feishu Open Platform docs:
  <https://docs.rs/open-lark/latest/open_lark/service/im/v1/message/struct.MessageService.html>.
- Endpoint constants for message send/get/update/reply/resources are visible in
  the `open-lark` generated endpoint table:
  <https://docs.rs/open-lark/latest/src/open_lark/core/endpoints/im.rs.html>.

## Event Model

Use Feishu event subscription via HTTP callback or WebSocket long connection.
Prefer the official SDK event dispatcher so callback challenge, signature
verification, encryption, and tenant token refresh stay outside our business
logic.

| Feishu/Lark input | Adapter trigger | Runtime action |
|---|---|---|
| `im.message.receive_v1` where bot is directly messaged | `message_received` | Resolve/create a runtime thread, then `POST /v1/threads/{id}/turns`. |
| `im.message.receive_v1` in a group where the bot is mentioned | `mention` | Strip the mention token, preserve sender/chat metadata, then start or steer a turn. |
| Message text beginning with `/deepseek`, `/plan`, `/agent`, `/yolo`, `/task`, `/stop`, `/compact` | `command` | Parse as bot command. Commands are a bot convention delivered through message-received events, not a separate Feishu event type. |
| Interactive-card button/action callbacks | `card_action` | Treat as command continuations: approve, interrupt, steer, open details, or start a task. |
| File/image/audio/media message | `attachment_received` | Download/stage the resource, then include a path/reference in the runtime turn. |

Event idempotency must use Feishu `message_id` plus event id/request id. Ignore
duplicates before touching the runtime API.

## Session Mapping

The adapter owns a small durable mapping table. It should live outside
`runtime_threads.rs`; the runtime should not learn Feishu-specific ids.

| Mapping key | Runtime target | Use case |
|---|---|---|
| `feishu:dm:{sender_open_id}` | `thread_id` | One persistent agent thread per direct-message user. |
| `feishu:chat:{chat_id}` | `thread_id` | Shared room thread for a group if the bot is used as a room participant. |
| `feishu:reply:{chat_id}:{root_id || message_id}` | `thread_id` | Feishu reply-thread/topic maps one-to-one to a runtime thread. |
| `feishu:task:{task_id}` | `task_id` + `thread_id` | Long-running autopilot task kicked off from chat. |

Resolution flow:

1. Extract `chat_id`, `message_id`, `root_id`, `parent_id`, sender id, and
   message type from the event.
2. Pick the mapping key:
   - direct message: sender key;
   - group mention without a reply root: chat key;
   - reply/threaded message: reply key.
3. If absent, create a runtime thread with `POST /v1/threads`.
4. Store `{mapping_key, runtime_thread_id, feishu_chat_id, root_message_id,
   last_bot_message_id, updated_at}`.
5. Start work with `POST /v1/threads/{id}/turns`.

## Message Translation

Inbound Feishu to runtime:

| Feishu message | Translation |
|---|---|
| `text` | Plain user message after removing bot mention syntax and command prefix. |
| `post` rich text | Convert to Markdown-like text: headings, paragraphs, links, mentions, code blocks, and quoted text. Preserve original JSON in adapter logs for debug. |
| `interactive` card action | Convert selected action id/value into a structured command string such as `/approve <tool_id>` or `/interrupt`. |
| `image` / `file` / `media` | Download into an adapter-controlled staging directory, then append an `@path` reference plus metadata. |
| `audio` | Prefer provided transcript if present; otherwise stage audio and pass to a configured STT step before calling the runtime. |

Runtime to Feishu:

| Runtime item | Feishu output |
|---|---|
| User/assistant text | Text reply for short output, rich `post` for code blocks and links, interactive card for progress/status summaries. |
| Tool start/progress | Card field update or compact text edit. Avoid posting every token/tool event. |
| Tool result with files | Upload or link artifact; include filename, size, and safe preview. |
| Approval/user-input request | Interactive card with approve/deny/edit buttons. |
| Error/interruption | Reply edit with terminal status and recovery action. |

Keep content limits in mind. Large runtime output should be summarized in chat
and exposed via artifact/path/link, not pasted wholesale.

## Streaming Strategy

Feishu is message-oriented; DeepSeek runtime emits replayable events over SSE.
The adapter should bridge them with reply-and-edit:

1. On a trigger, create or reuse a runtime thread.
2. Reply immediately in Feishu with a short placeholder message/card and store
   `last_bot_message_id`.
3. Start the turn with `POST /v1/threads/{thread_id}/turns`.
4. Subscribe to `GET /v1/threads/{thread_id}/events?since_seq=<last_seq>`.
5. Coalesce runtime event deltas into edits every 500-1500 ms or on semantic
   boundaries (`agent.message.done`, tool completion, turn completion).
6. Use message update for text/post output. If using interactive cards, use the
   Feishu card update/patch API for progress panels.
7. On completion, replace the placeholder with final answer, cost/runtime
   metadata, and action buttons.

Do not stream every token as a Feishu API call. It will be noisy, rate-limit
prone, and hard to read.

## Runtime API Mapping

| Bot capability | Runtime API endpoint | Owning module |
|---|---|---|
| Health check before accepting callbacks | `GET /health` | `runtime_api.rs` |
| Create mapped conversation | `POST /v1/threads` | `runtime_api.rs` -> `runtime_threads.rs::create_thread` |
| Fetch thread state for adapter cache repair | `GET /v1/threads/{id}` | `runtime_api.rs` -> `runtime_threads.rs::get_thread_detail` |
| Archive/rename/change mode/model | `PATCH /v1/threads/{id}` | `runtime_api.rs` -> `runtime_threads.rs::update_thread` |
| Start a chat turn | `POST /v1/threads/{id}/turns` | `runtime_api.rs` -> `runtime_threads.rs::start_turn` |
| Stream progress/events | `GET /v1/threads/{id}/events` | `runtime_api.rs` -> `runtime_threads.rs::events_since` + broadcast |
| Teammate adds steering while agent runs | `POST /v1/threads/{id}/turns/{turn_id}/steer` | `runtime_api.rs` -> `runtime_threads.rs::steer_turn` |
| Stop current work from `/stop` or button | `POST /v1/threads/{id}/turns/{turn_id}/interrupt` | `runtime_api.rs` -> `runtime_threads.rs::interrupt_turn` |
| Manual compaction from `/compact` | `POST /v1/threads/{id}/compact` | `runtime_api.rs` -> `runtime_threads.rs::compact_thread` |
| Kick off overnight/autopilot work | `POST /v1/tasks` | `runtime_api.rs` -> `task_manager.rs::add_task` |
| Poll task card | `GET /v1/tasks/{id}` | `runtime_api.rs` -> `task_manager.rs::get_task` |
| Cancel task | `POST /v1/tasks/{id}/cancel` | `runtime_api.rs` -> `task_manager.rs::cancel_task` |
| Show workspace snapshot | `GET /v1/workspace/status` | `runtime_api.rs` |
| Show usage/cost card | `GET /v1/usage` | `runtime_api.rs` -> runtime usage aggregation |

`POST /v1/stream` is useful for smoke tests and one-shot demos, but the bot
should use durable threads for production so chat sessions survive restarts.

## Feishu SDK Feature Mapping

| Feishu/Open Platform feature | Adapter use | Runtime counterpart |
|---|---|---|
| Tenant access token management | SDK client construction | None; adapter-only concern. |
| Callback challenge/signature/encryption | Reject forged webhooks before runtime calls | None; adapter-only concern. |
| `im.message.receive_v1` | Inbound prompt, mention, command, attachment trigger | `POST /v1/threads/{id}/turns` |
| Send message | First placeholder or direct answer | Feishu output for runtime turn/task status |
| Reply message | Keep bot output attached to the triggering Feishu message/thread | Store `last_bot_message_id` in adapter mapping |
| Update message / card patch | Incremental streaming edits | `GET /v1/threads/{id}/events` |
| Get message/history | Reconstruct Feishu reply chain when mapping is missing | Seed/choose runtime thread; do not backfill runtime history blindly |
| Download message resource | File/image/audio passthrough | Stage file, add `@path`/metadata to turn |
| Upload file/image | Return artifacts from workspace | Upload artifact or post signed/local link |
| Interactive cards | Approvals, cancel, steer, details | `steer`, `interrupt`, task cancel, or new turn |
| Reactions | Lightweight status acknowledgements | Optional UI sugar; not a runtime primitive |

## Voice

Feishu voice should be passthrough, not a bespoke model mode:

1. If the message payload includes platform transcription, use it as the prompt
   text and attach audio metadata.
2. If only audio/file resource data is present, download and stage the audio.
3. Run a configurable STT provider outside the runtime, then submit the
   transcript to the runtime thread.
4. Preserve an `audio_ref` in adapter metadata so the Feishu card can show what
   was transcribed.
5. Reply in text by default. Voice replies require explicit later scope because
   they introduce TTS provider choice, storage, and upload policy.

## File Pass-Through

Inbound:

1. On file/image/media/audio messages, call Feishu resource download for the
   message resource.
2. Store under an adapter staging root, for example
   `~/.deepseek/feishu/attachments/{tenant_key}/{message_id}/`.
3. Validate size/type before adding to a runtime turn.
4. Add a prompt section with filename, MIME-ish type, size, source chat, and
   local path. Use `@path` when the existing TUI attachment parser can consume
   the file.

Outbound:

1. For small text/code, send as text/post/card.
2. For generated files, upload the artifact to Feishu or post a link if upload
   is disabled.
3. Never upload workspace files automatically because a chat mention asked for
   it; require explicit command/card confirmation for broad or sensitive paths.

## MVP Scope

v0.8.15 should stop at design or a narrow proof of concept:

- single tenant app;
- direct messages and group mentions only;
- one Feishu mapping store;
- text/rich-text input and text/card output;
- durable runtime threads;
- SSE-to-edit streaming;
- no multi-user arbitration, no voice generation, no arbitrary file upload
  without explicit confirmation.

## Risks

- Feishu callback content is untrusted input. It can contain prompt injection,
  external links, or requests to leak workspace files. Treat it exactly like a
  GitHub issue body or web page.
- Runtime API is local by default. A deployed bot needs authentication, tenant
  allow-listing, secret rotation, and ingress controls before exposure.
- Group chat is multi-user. The first implementation should make steering and
  interrupt visible to the group and preserve who issued each command.
- Incremental edits need throttling and a final reconciliation pass because
  Feishu and runtime event delivery can both retry.
