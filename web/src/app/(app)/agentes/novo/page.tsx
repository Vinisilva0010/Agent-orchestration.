"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { AgentBuilder } from "@/components/agent-builder";
import { useMe } from "@/components/shell";
import { PageTitle } from "@/components/ui";

export default function NewAgentPage() {
  const me = useMe();
  const router = useRouter();

  if (me && me.role !== "admin") {
    return (
      <>
        <PageTitle>Criar agente</PageTitle>
        <p className="text-lg font-bold">Só administradores criam agentes.</p>
        <Link href="/agentes" className="text-lg font-bold underline">Voltar para Agentes</Link>
      </>
    );
  }
  return (
    <>
      <PageTitle subtitle="Depois de criado, dê acesso às pessoas que vão usar o agente.">Criar agente</PageTitle>
      <AgentBuilder mode="new"
        onSaved={(id) => router.push(`/agentes/${encodeURIComponent(id)}/editar?criado=1`)} />
    </>
  );
}
