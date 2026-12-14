"use client";

import { CHAT_PROVIDERS, MAIN_PROVIDERS, ProviderKey } from "@/components/provider-key";
import { useMe } from "@/components/shell";
import { ErrorNote, PageTitle } from "@/components/ui";
import { messageFor } from "@/lib/api";
import type { Credential } from "@/lib/types";
import { usePoll } from "@/lib/use-poll";

export default function SettingsPage() {
  const me = useMe();
  const isAdmin = me?.role === "admin";
  const credentials = usePoll<Credential[]>(isAdmin ? "/api/credentials" : null, 30_000);

  if (me && !isAdmin) {
    return (
      <>
        <PageTitle>Configurações</PageTitle>
        <p className="text-lg">Só administradores podem mudar as configurações.</p>
      </>
    );
  }

  return (
    <>
      <PageTitle subtitle="Chaves das empresas de IA que os agentes usam.">Configurações</PageTitle>
      <p className="text-lg">
        As chaves ficam guardadas cifradas num serviço separado. Nenhuma tela, agente ou registro mostra a chave.
      </p>
      {credentials.error ? <ErrorNote>{messageFor(credentials.error)}</ErrorNote> : null}
      {credentials.loading ? <p className="text-lg">Carregando...</p> : null}
      {credentials.data ? (
        <div className="flex flex-col gap-6">
          {MAIN_PROVIDERS.map((provider) => (
            <ProviderKey key={provider.id} id={provider.id} name={provider.name}
              credential={credentials.data?.find((item) => item.provider === provider.id)}
              onChanged={credentials.refresh} />
          ))}
          <details className="rounded-[10px] border-2 border-ink bg-paper px-4 py-3"
            open={credentials.data.some((item) => CHAT_PROVIDERS.some((provider) => provider.id === item.provider))}>
            <summary className="cursor-pointer text-2xl font-bold">
              Outras empresas de IA: DeepSeek, Qwen, Kimi, GLM, MiniMax e OpenRouter
            </summary>
            <p className="mt-3 text-lg">
              Costumam cobrar menos por uso. Guardar uma chave aqui não troca a empresa que os agentes usam:
              essa escolha é feita na instalação.
            </p>
            <div className="mt-4 flex flex-col gap-6">
              {CHAT_PROVIDERS.map((provider) => (
                <ProviderKey key={provider.id} id={provider.id} name={provider.name}
                  credential={credentials.data?.find((item) => item.provider === provider.id)}
                  onChanged={credentials.refresh} />
              ))}
            </div>
          </details>
        </div>
      ) : null}
    </>
  );
}
