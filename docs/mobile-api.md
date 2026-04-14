# Mobile compatibility API

Until the `dotagents-mono` app contract is available, this MVP keeps the API simple and stable.

## Discovery

- `GET /health`
- `GET /v1/capabilities`
- `GET /api/capabilities`

## Sessions

- `POST /v1/sessions`
- `GET /v1/sessions`
- `GET /v1/sessions/:id`
- same routes under `/api/sessions`

Create payload:

```json
{ "client_id": "ios", "title": "Morning session" }
```

## Messages

- `POST /v1/sessions/:id/messages`
- `GET /v1/sessions/:id/messages`
- same routes under `/api/sessions/:id/messages`

Post payload:

```json
{ "content": "Plan my day" }
```

The response contains the user message, assistant message, and updated session snapshot.

## Voice

- `POST /v1/sessions/:id/voice/start`
- `POST /v1/sessions/:id/voice/stop`
- same routes under `/api/sessions/:id/voice/*`

The MVP toggles session state only. Audio upload, websocket streaming, STT, and TTS are next-step integrations.

## Events

- `GET /v1/sessions/:id/events`
- `GET /api/sessions/:id/events`

Returns an SSE `snapshot` event with the current session.
