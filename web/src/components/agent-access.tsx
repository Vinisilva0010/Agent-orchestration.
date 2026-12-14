"use client";

import { useState } from "react";
import { ROLE_LABELS, api, messageFor } from "@/lib/api";
import { LEVEL_LABELS } from "@/lib/format";
import type { PersonAccess } from "@/lib/types";
import { usePoll } from "@/lib/use-poll";
import { ErrorNote, inputClass } from "./ui";

/** Who may use one agent, set from the agent's own page (administrators). */
export function AgentAccess({ agentId }: { agentId: string }) {
  const people = usePoll<PersonAccess[]>(`/api/agents/${encodeURIComponent(agentId)}/people`);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function setLevel(person: PersonAccess, level: string) {
    setBusy(true);
    setError(null);
    const path = `/api/users/${person.id}/agents/${encodeURIComponent(agentId)}`;
    try {
      if (level === "none") {
        await api(path, { method: "DELETE" });
      } else {
        await api(path, { method: "PUT", body: { level } });
      }
      people.refresh();
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
    }
  }

  if (people.error) {
    return <ErrorNote>{messageFor(people.error)}</ErrorNote>;
  }
  if (!people.data) {
    return <p className="text-lg font-bold">Carregando...</p>;
  }
  return (
    <div className="flex flex-col gap-4">
      {error ? <ErrorNote>{error}</ErrorNote> : null}
      <ul className="flex flex-col gap-3">
        {people.data.map((person) => {
          const id = `access-${person.id}`;
          return (
            <li key={person.id}
              className="flex flex-wrap items-center justify-between gap-3 rounded-[10px] border-2 border-ink bg-paper px-4 py-3">
              <span className="flex flex-col">
                <label htmlFor={id} className="text-lg font-bold">{person.display_name}</label>
                <span className="break-all text-base">{person.email} · {ROLE_LABELS[person.role]}</span>
              </span>
              {person.role === "admin" ? (
                <span className="text-base font-bold">Usa e gerencia todos os agentes</span>
              ) : (
                <select id={id} value={person.level ?? "none"} disabled={busy}
                  onChange={(event) => setLevel(person, event.target.value)} className={inputClass}>
                  <option value="none">Sem acesso</option>
                  <option value="use">{LEVEL_LABELS.use}</option>
                  <option value="manage">{LEVEL_LABELS.manage}</option>
                </select>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
