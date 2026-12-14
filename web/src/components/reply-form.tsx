"use client";

import { useState, type FormEvent } from "react";
import { api, messageFor } from "@/lib/api";
import { TASK_MAX_CHARS, taskLength } from "@/lib/format";
import { ErrorNote, buttonPrimary, inputClass } from "./ui";

/**
 * Answers the agent in the same task: it keeps the whole conversation and
 * what is left of the task's spending limit.
 */
export function ReplyForm({ runId, onSent }: { runId: string; onSent: () => void }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const length = taskLength(text);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (length === 0) {
      setError("Escreva sua resposta para o agente.");
      return;
    }
    if (length > TASK_MAX_CHARS) {
      setError(`A mensagem pode ter no máximo ${TASK_MAX_CHARS} caracteres.`);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await api(`/api/runs/${encodeURIComponent(runId)}/messages`, { method: "POST", body: { text } });
      setText("");
      onSent();
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-3 rounded-2xl border-2 border-ink bg-paper p-5" noValidate>
      <label htmlFor={`reply-${runId}`} className="text-lg font-bold">Responder ao agente</label>
      <textarea id={`reply-${runId}`} value={text} rows={3} onChange={(event) => setText(event.target.value)}
        aria-describedby={`reply-help-${runId}`} className={`${inputClass} resize-y`} />
      <p id={`reply-help-${runId}`} className="text-base font-bold">
        O agente continua esta mesma conversa, com o limite de gasto que sobrou desta tarefa.
      </p>
      {error ? <ErrorNote>{error}</ErrorNote> : null}
      <button type="submit" disabled={busy} className={`${buttonPrimary} self-start`}>
        {busy ? "Enviando..." : "Enviar resposta"}
      </button>
    </form>
  );
}
