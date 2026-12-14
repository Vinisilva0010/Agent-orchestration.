"use client";

import Link from "next/link";
import { useParams, useSearchParams } from "next/navigation";
import { useState } from "react";
import { AgentAccess } from "@/components/agent-access";
import { AgentBuilder } from "@/components/agent-builder";
import { useMe } from "@/components/shell";
import { Card, ErrorNote, InfoNote, PageTitle, buttonDanger, buttonSecondary } from "@/components/ui";
import { ApiError, api, messageFor } from "@/lib/api";
import { formFromAgent } from "@/lib/builder";
import type { AgentDetail } from "@/lib/types";
import { usePoll } from "@/lib/use-poll";

export default function EditAgentPage() {
  const { id } = useParams<{ id: string }>();
  const created = useSearchParams().get("criado") === "1";
  const me = useMe();
  const path = `/api/agents/${encodeURIComponent(id)}`;
  // Read once: polling would overwrite what the administrator is typing.
  const agent = usePoll<AgentDetail>(path, 24 * 60 * 60 * 1000);
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function setArchived(archived: boolean) {
    setBusy(true);
    setError(null);
    try {
      await api(path, { method: "PATCH", body: { archived } });
      agent.refresh();
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
      setConfirmArchive(false);
    }
  }

  if (me && me.role !== "admin") {
    return (
      <>
        <PageTitle>Editar agente</PageTitle>
        <p className="text-lg font-bold">Só administradores mudam agentes.</p>
      </>
    );
  }
  if (agent.error instanceof ApiError && agent.error.status === 404) {
    return (
      <>
        <PageTitle>Agente não encontrado</PageTitle>
        <Link href="/agentes" className="text-lg font-bold underline">Voltar para Agentes</Link>
      </>
    );
  }
  if (!agent.data) {
    return agent.error ? <ErrorNote>{messageFor(agent.error)}</ErrorNote> : <p className="text-lg font-bold">Carregando...</p>;
  }

  const data = agent.data;
  return (
    <>
      <PageTitle subtitle={<Link href={`/agentes/${encodeURIComponent(data.id)}`} className="underline">Abrir a página do agente</Link>}>
        Editar: {data.display_name}
      </PageTitle>
      {created ? <InfoNote>Agente criado. Agora escolha quem pode usá-lo, no fim desta página.</InfoNote> : null}

      {/* The key reloads the form if the agent was saved under another state. */}
      <AgentBuilder key={data.id} mode="edit" initial={formFromAgent(data)} onSaved={() => agent.refresh()} />

      <section className="flex flex-col gap-4" aria-labelledby="access-title">
        <h2 id="access-title" className="text-[28px] font-bold">Quem pode usar</h2>
        <p className="text-base font-bold">
          Quem pode usar dá tarefas. Quem pode gerenciar também decide aprovações e libera mais gasto.
        </p>
        <AgentAccess agentId={data.id} />
      </section>

      <section className="flex flex-col gap-4" aria-labelledby="archive-title">
        <h2 id="archive-title" className="text-[28px] font-bold">{data.archived ? "Agente arquivado" : "Arquivar"}</h2>
        <Card>
          {data.archived ? (
            <>
              <p className="text-lg">Ninguém pode dar tarefas a este agente. O histórico continua guardado.</p>
              <button type="button" disabled={busy} onClick={() => setArchived(false)} className={`${buttonSecondary} self-start`}>
                Reativar agente
              </button>
            </>
          ) : confirmArchive ? (
            <>
              <p className="text-lg font-bold">
                Arquivar? Ninguém mais poderá dar tarefas a ele. Nada é apagado e dá para reativar depois.
              </p>
              <div className="flex flex-wrap gap-3">
                <button type="button" disabled={busy} onClick={() => setArchived(true)} className={buttonDanger}>
                  Sim, arquivar
                </button>
                <button type="button" onClick={() => setConfirmArchive(false)} className={buttonSecondary}>Não</button>
              </div>
            </>
          ) : (
            <>
              <p className="text-lg">Um agente arquivado para de receber tarefas. O histórico continua guardado.</p>
              <button type="button" onClick={() => setConfirmArchive(true)} className={`${buttonDanger} self-start`}>
                Arquivar agente
              </button>
            </>
          )}
          {error ? <ErrorNote>{error}</ErrorNote> : null}
        </Card>
      </section>
    </>
  );
}
