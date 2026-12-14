"use client";

import { useState, type FormEvent } from "react";
import { api, messageFor } from "@/lib/api";
import { Card, ErrorNote, InfoNote, buttonPrimary, inputClass } from "./ui";

/** Changes the person's own password. Every other session ends. */
export function PasswordForm() {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [repeat, setRepeat] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setDone(false);
    if ([...next].length < 15) {
      setError("A nova senha precisa ter pelo menos 15 caracteres. Uma frase curta funciona bem.");
      return;
    }
    if (next !== repeat) {
      setError("A nova senha e a repetição estão diferentes.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await api("/api/me/password", { method: "PUT", body: { current_password: current, new_password: next } });
      setCurrent("");
      setNext("");
      setRepeat("");
      setDone(true);
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card>
      <form onSubmit={submit} className="flex flex-col gap-4" noValidate>
        {[
          { id: "password-current", label: "Senha atual", value: current, set: setCurrent, auto: "current-password" },
          { id: "password-new", label: "Nova senha (pelo menos 15 caracteres)", value: next, set: setNext, auto: "new-password" },
          { id: "password-repeat", label: "Repita a nova senha", value: repeat, set: setRepeat, auto: "new-password" },
        ].map((field) => (
          <div key={field.id} className="flex flex-col gap-2">
            <label htmlFor={field.id} className="text-lg font-bold">{field.label}</label>
            <input id={field.id} type="password" value={field.value} autoComplete={field.auto}
              onChange={(event) => field.set(event.target.value)} className={`${inputClass} max-w-md`} />
          </div>
        ))}
        {error ? <ErrorNote>{error}</ErrorNote> : null}
        {done ? <InfoNote>Senha trocada. As outras sessões da sua conta foram encerradas.</InfoNote> : null}
        <button type="submit" disabled={busy} className={`${buttonPrimary} self-start`}>
          {busy ? "Trocando..." : "Trocar senha"}
        </button>
      </form>
    </Card>
  );
}
