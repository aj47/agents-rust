import { createCliRenderer } from "@opentui/core"
import { createRoot, useKeyboard } from "@opentui/react"
import { useCallback, useEffect, useMemo, useState } from "react"

type Role = "user" | "assistant" | "system"
type Message = { id: string; role: Role; content: string }
type Session = {
  id: string
  title: string
  state: "idle" | "listening" | "thinking" | "speaking"
  voice: { active: boolean; muted: boolean; sample_rate_hz: number }
  messages: Message[]
}
type AgentTurn = { session: Session }

const serverUrl = process.env.DOTAGENTS_SERVER_URL ?? "http://127.0.0.1:3777"

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`${serverUrl}${path}`, {
    headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
    ...init,
  })
  if (!response.ok) throw new Error(`${init?.method ?? "GET"} ${path}: ${response.status}`)
  return response.json() as Promise<T>
}

function App() {
  const [session, setSession] = useState<Session | null>(null)
  const [prompt, setPrompt] = useState("")
  const [status, setStatus] = useState("connecting")

  const transcript = useMemo(() => session?.messages ?? [], [session])

  const refresh = useCallback(async () => {
    if (!session) return
    setSession(await request<Session>(`/v1/sessions/${session.id}`))
  }, [session])

  const toggleVoice = useCallback(async () => {
    if (!session) return
    const action = session.voice.active ? "stop" : "start"
    setStatus(action === "start" ? "listening" : "idle")
    setSession(await request<Session>(`/v1/sessions/${session.id}/voice/${action}`, { method: "POST" }))
  }, [session])

  const submitPrompt = useCallback(async (value: string) => {
    if (!session || !value.trim()) return
    setStatus("thinking")
    const turn = await request<AgentTurn>(`/v1/sessions/${session.id}/messages`, {
      method: "POST",
      body: JSON.stringify({ content: value.trim() }),
    })
    setPrompt("")
    setStatus("idle")
    setSession(turn.session)
  }, [session])

  const handlePromptSubmit = useCallback((value: unknown) => {
    const nextPrompt = typeof value === "string" ? value : prompt
    void submitPrompt(nextPrompt)
  }, [prompt, submitPrompt])

  useEffect(() => {
    request<Session>("/v1/sessions", {
      method: "POST",
      body: JSON.stringify({ client_id: "opentui-desktop", title: "Desktop voice session" }),
    })
      .then((created) => { setSession(created); setStatus("idle") })
      .catch((error) => setStatus(error.message))
  }, [])

  useKeyboard((key) => {
    if (key.name === "escape") process.exit(0)
    if (key.name === "space" && !key.repeated) void toggleVoice()
    if (key.name === "r" && !key.repeated) void refresh()
  })

  return (
    <box style={{ flexDirection: "column", padding: 1, gap: 1 }}>
      <ascii-font text="dotagents" font="tiny" />
      <box title="Session" style={{ border: true, paddingLeft: 1, paddingRight: 1 }}>
        <text>{session ? `${session.title} • ${session.state} • ${status}` : status}</text>
      </box>
      <box style={{ flexDirection: "row", gap: 1, flexGrow: 1 }}>
        <box title="Controls" style={{ border: true, width: 34, padding: 1 }}>
          <text>Space: push-to-talk toggle</text>
          <text>Enter: send prompt</text>
          <text>r: refresh session</text>
          <text>Esc: quit</text>
          <text>{`Server: ${serverUrl}`}</text>
        </box>
        <scrollbox title="Transcript" focused style={{ border: true, flexGrow: 1, padding: 1 }}>
          {transcript.map((message) => (
            <box key={message.id} style={{ marginBottom: 1 }}>
              <text fg={message.role === "assistant" ? "#7dd3fc" : "#facc15"}>{message.role}</text>
              <text>{message.content}</text>
            </box>
          ))}
        </scrollbox>
      </box>
      <box title="Prompt" style={{ border: true, height: 3 }}>
        <input
          placeholder="Type, then press Enter..."
          focused
          onInput={setPrompt}
          onSubmit={handlePromptSubmit}
        />
      </box>
      <text fg="#6b7280">{prompt ? `draft: ${prompt}` : "voice-first MVP: space toggles listening; text fallback is always available"}</text>
    </box>
  )
}

const renderer = await createCliRenderer({ exitOnCtrlC: false })
createRoot(renderer).render(<App />)
