"use client";

import { useState } from "react";
import { api, messageFor } from "@/lib/api";
import { usePoll } from "@/lib/use-poll";
import { Card, ErrorNote, InfoNote, buttonDanger, buttonPrimary, buttonSecondary } from "./ui";

type Status = { linked: boolean; bot_username: string | null };
type Code = { code: string; minutes: number };

/** Links the person's Telegram chat with a one-time code. */
export function TelegramLink() {
  const status = usePoll<Status>("/api/me/telegram");
  const [code, setCode] = useState<Code | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmUnlink, setConfirmUnlink] = useState(false);

  async function newCode() {
    setBusy(true);
    setError(null);
    try {
      setCode(await api<Code>("/api/me/telegram", { method: "POST" }));
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
    }
  }

  async function unlink() {
    setBusy(true);
    setError(null);
    try {
      await api("/api/me/telegram", { method: "DELETE" });
      setCode(null);
      status.refresh();
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
      setConfirmUnlink(false);
    }
  }

  if (!status.data) {
    return status.error ? <ErrorNote>{messageFor(status.error)}</ErrorNote> : <p className="text-lg font-bold">Carregando...</p>;
  }
  const bot = status.data.bot_username;
  if (!bot) {
    return (
      <Card>
        <p className="text-lg font-bold">O Telegram ainda não foi ligado neste espaço de trabalho.</p>
        <p className="text-base">Um administrador precisa iniciar o bot no servidor.</p>
      </Card>
    );
  }
  const botLink = `https://t.me/${bot}`;

  return (
    <Card>
      {status.data.linked ? (
        <>
          <p className="text-lg font-bold">Seu Telegram está ligado. Fale com os agentes em @{bot}.</p>
          <p className="text-base">
            Lá você manda pedidos, recebe as respostas e continua as conversas. Aprovações são sempre decididas aqui.
          </p>
          {confirmUnlink ? (
            <div className="flex flex-wrap items-center gap-3">
              <span className="text-lg">Desligar? O bot para de responder e de mandar avisos.</span>
              <button type="button" disabled={busy} onClick={unlink} className={buttonDanger}>Sim, desligar</button>
              <button type="button" onClick={() => setConfirmUnlink(false)} className={buttonSecondary}>Não</button>
            </div>
          ) : (
            <button type="button" onClick={() => setConfirmUnlink(true)} className={`${buttonDanger} self-start`}>
              Desligar o Telegram
            </button>
          )}
        </>
      ) : (
        <>
          <p className="text-lg">
            Ligue seu Telegram para mandar pedidos aos agentes e receber as respostas no celular.
          </p>
          <ol className="flex list-decimal flex-col gap-2 pl-6 text-lg">
            <li>Gere um código abaixo.</li>
            <li>
              Abra o bot{" "}
              <a href={botLink} target="_blank" rel="noopener noreferrer" className="font-bold underline">@{bot}</a>{" "}
              no Telegram.
            </li>
            <li>Mande para ele a mensagem com o código.</li>
          </ol>
          {code ? (
            <InfoNote>
              Mande para o bot: /vincular {code.code} (vale por {code.minutes} minutos e funciona uma vez)
            </InfoNote>
          ) : null}
          <button type="button" disabled={busy} onClick={newCode} className={`${buttonPrimary} self-start`}>
            {code ? "Gerar outro código" : "Gerar código"}
          </button>
          <button type="button" onClick={() => status.refresh()} className="self-start text-lg font-bold underline">
            Já mandei, atualizar
          </button>
        </>
      )}
      {error ? <ErrorNote>{error}</ErrorNote> : null}
    </Card>
  );
}
