"use client";

import { useState, type FormEvent } from "react";
import { api, messageFor } from "@/lib/api";
import {
  DESCRIPTION_MAX_CHARS,
  INSTRUCTIONS_MAX_CHARS,
  MAX_STEPS,
  TEMPLATES,
  TIERS,
  TIER_LABELS,
  buildPayload,
  changeFrom,
  changeTier,
  emptyForm,
  slugify,
  tiersAbove,
  toggleApproval,
  toggleTool,
  type BuilderForm,
} from "@/lib/builder";
import { toolDescription, toolLabel } from "@/lib/format";
import type { Tier, ToolEntry } from "@/lib/types";
import { usePoll } from "@/lib/use-poll";
import { Card, ErrorNote, InfoNote, IrreversibleTag, buttonPrimary, inputClass } from "./ui";

type Props =
  | { mode: "new"; onSaved: (id: string) => void }
  | { mode: "edit"; initial: BuilderForm; onSaved: (id: string) => void };

const sectionTitle = "text-[28px] font-bold";
const fieldLabel = "text-lg font-bold";
const help = "text-base font-bold";

/**
 * Creates or changes an agent: what it is, what it is told, which tools it
 * has, which of them ask a person first, its model and its spending. Built
 * for people who are not technical: every choice is explained in place.
 */
export function AgentBuilder(props: Props) {
  const catalog = usePoll<ToolEntry[]>("/api/tools", 60_000);
  const [form, setForm] = useState<BuilderForm>(props.mode === "edit" ? props.initial : emptyForm());
  const [template, setTemplate] = useState(TEMPLATES[0].key);
  // The id follows the name until someone types an id of their own.
  const [idTouched, setIdTouched] = useState(props.mode === "edit");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const isNew = props.mode === "new";

  function update(change: Partial<BuilderForm>) {
    setSaved(false);
    setForm((current) => ({ ...current, ...change }));
  }

  function chooseTemplate(key: string) {
    const chosen = TEMPLATES.find((entry) => entry.key === key) ?? TEMPLATES[0];
    setTemplate(chosen.key);
    setIdTouched(false);
    setForm(emptyForm(chosen));
  }

  function rename(displayName: string) {
    update(idTouched ? { displayName } : { displayName, id: slugify(displayName) });
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setSaved(false);
    const result = buildPayload(form, catalog.data ?? []);
    if ("error" in result) {
      setError(result.error);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (isNew) {
        await api("/api/agents", { method: "POST", body: result.payload });
      } else {
        await api(`/api/agents/${encodeURIComponent(form.id)}`, {
          method: "PATCH",
          body: changeFrom(result.payload),
        });
        setSaved(true);
      }
      props.onSaved(result.payload.id);
    } catch (failure) {
      setError(messageFor(failure));
    } finally {
      setBusy(false);
    }
  }

  const instructionsLength = [...form.instructions].length;
  const descriptionLength = [...form.description].length;

  return (
    <form onSubmit={submit} className="flex flex-col gap-8" noValidate>
      {isNew ? (
        <section className="flex flex-col gap-4" aria-labelledby="template-title">
          <h2 id="template-title" className={sectionTitle}>1. Comece por um modelo</h2>
          <p className={help}>Escolher um modelo preenche o formulário. Você pode mudar tudo depois.</p>
          <fieldset className="grid gap-3 md:grid-cols-2">
            <legend className="sr-only">Modelo de agente</legend>
            {TEMPLATES.map((entry) => (
              <label key={entry.key}
                className={`flex cursor-pointer gap-3 rounded-2xl border-2 p-4 ${template === entry.key ? "border-action bg-panel" : "border-ink bg-paper"}`}>
                <input type="radio" name="template" value={entry.key} checked={template === entry.key}
                  onChange={() => chooseTemplate(entry.key)} className="mt-1 h-5 w-5 shrink-0 accent-action" />
                <span className="flex flex-col gap-1">
                  <span className="text-xl font-bold">{entry.title}</span>
                  <span className="text-base">{entry.summary}</span>
                </span>
              </label>
            ))}
          </fieldset>
        </section>
      ) : null}

      <section className="flex flex-col gap-4" aria-labelledby="who-title">
        <h2 id="who-title" className={sectionTitle}>{isNew ? "2. " : ""}Quem é o agente</h2>
        <Card>
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-name" className={fieldLabel}>Nome</label>
            <input id="agent-name" value={form.displayName} onChange={(event) => rename(event.target.value)}
              maxLength={100} className={inputClass} autoComplete="off" />
          </div>
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-description" className={fieldLabel}>O que ele faz, em uma frase</label>
            <textarea id="agent-description" value={form.description} rows={2}
              onChange={(event) => update({ description: event.target.value })}
              aria-describedby="agent-description-help" className={`${inputClass} resize-y`} />
            <p id="agent-description-help" className={help}>
              Aparece para quem usa o agente. {descriptionLength} de {DESCRIPTION_MAX_CHARS} caracteres.
            </p>
          </div>
        </Card>
      </section>

      <section className="flex flex-col gap-4" aria-labelledby="instructions-title">
        <h2 id="instructions-title" className={sectionTitle}>{isNew ? "3. " : ""}Instruções</h2>
        <Card>
          <label htmlFor="agent-instructions" className={fieldLabel}>
            Explique o trabalho como explicaria para uma pessoa nova na equipe
          </label>
          <textarea id="agent-instructions" value={form.instructions} rows={9}
            onChange={(event) => update({ instructions: event.target.value })}
            aria-describedby="agent-instructions-help" className={`${inputClass} resize-y`} />
          <p id="agent-instructions-help"
            className={`${help} ${instructionsLength > INSTRUCTIONS_MAX_CHARS ? "text-danger-ink" : ""}`}>
            {instructionsLength} de {INSTRUCTIONS_MAX_CHARS} caracteres. As regras de segurança do sistema sempre
            valem: estas instruções somam a elas, nunca as desligam.
          </p>
        </Card>
      </section>

      <section className="flex flex-col gap-4" aria-labelledby="tools-title">
        <h2 id="tools-title" className={sectionTitle}>{isNew ? "4. " : ""}Ferramentas</h2>
        <p className={help}>O agente só usa as ferramentas marcadas. Sem nenhuma, ele apenas escreve respostas.</p>
        {catalog.error ? <ErrorNote>{messageFor(catalog.error)}</ErrorNote> : null}
        {!catalog.data && !catalog.error ? <p className="text-lg font-bold">Carregando...</p> : null}
        <ul className="flex flex-col gap-3">
          {(catalog.data ?? []).map((tool) => {
            const on = form.tools.includes(tool.name);
            const asks = form.approvalTools.includes(tool.name);
            const id = `tool-${tool.name}`;
            return (
              <li key={tool.name} className={`flex flex-col gap-3 rounded-2xl border-2 p-4 ${on ? "border-action" : "border-ink"} bg-paper`}>
                <div className="flex flex-wrap items-start gap-3">
                  <input id={id} type="checkbox" checked={on}
                    onChange={(event) => setForm((current) => toggleTool(current, tool.name, event.target.checked))}
                    className="mt-1 h-6 w-6 shrink-0 accent-action" aria-describedby={`${id}-help`} />
                  <div className="flex flex-1 flex-col gap-1">
                    <label htmlFor={id} className="text-xl font-bold">{toolLabel(tool.name)}</label>
                    <p id={`${id}-help`} className="text-lg">{toolDescription(tool.name, "")}</p>
                    {tool.needs_sandbox ? (
                      <p className={help}>Funciona só quando o ambiente isolado de Python está ligado no servidor.</p>
                    ) : null}
                    {tool.irreversible ? <div className="mt-1"><IrreversibleTag /></div> : null}
                  </div>
                </div>
                {on && tool.irreversible ? (
                  <p className="text-lg font-bold">Sempre espera a aprovação de uma pessoa antes de cada uso.</p>
                ) : null}
                {on && !tool.irreversible ? (
                  <label className="flex items-center gap-3 text-lg font-bold">
                    <input type="checkbox" checked={asks} className="h-6 w-6 shrink-0 accent-action"
                      onChange={(event) => setForm((current) => toggleApproval(current, tool.name, event.target.checked))} />
                    Pedir aprovação de uma pessoa antes de cada uso
                  </label>
                ) : null}
              </li>
            );
          })}
        </ul>
      </section>

      <section className="flex flex-col gap-4" aria-labelledby="model-title">
        <h2 id="model-title" className={sectionTitle}>{isNew ? "5. " : ""}Modelo e gastos</h2>
        <Card>
          <fieldset className="flex flex-col gap-3">
            <legend className={`${fieldLabel} mb-2`}>Modelo de IA</legend>
            <div className="grid gap-3 md:grid-cols-3">
              {TIERS.map((tier) => (
                <label key={tier}
                  className={`flex cursor-pointer gap-3 rounded-[10px] border-2 p-4 ${form.tier === tier ? "border-action bg-panel" : "border-ink bg-paper"}`}>
                  <input type="radio" name="tier" value={tier} checked={form.tier === tier}
                    onChange={() => setForm((current) => changeTier(current, tier))}
                    className="mt-1 h-5 w-5 shrink-0 accent-action" />
                  <span className="flex flex-col gap-1">
                    <span className="text-lg font-bold">{TIER_LABELS[tier].label}</span>
                    <span className="text-base">{TIER_LABELS[tier].help}</span>
                  </span>
                </label>
              ))}
            </div>
          </fieldset>
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-budget" className={fieldLabel}>Limite de gasto por tarefa (US$)</label>
            <input id="agent-budget" value={form.budget} inputMode="decimal"
              onChange={(event) => update({ budget: event.target.value })}
              aria-describedby="agent-budget-help" className={`${inputClass} max-w-xs`} />
            <p id="agent-budget-help" className={help}>
              Uma tarefa que chega nesse valor para e espera uma pessoa decidir. Máximo de US$ 100,00.
            </p>
          </div>
        </Card>
      </section>

      <details className="rounded-2xl border-2 border-ink bg-paper p-6">
        <summary className="cursor-pointer text-xl font-bold">Opções avançadas</summary>
        <div className="mt-4 flex flex-col gap-5">
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-id" className={fieldLabel}>Código do agente</label>
            <input id="agent-id" value={form.id} disabled={!isNew} autoComplete="off"
              onChange={(event) => {
                setIdTouched(true);
                update({ id: event.target.value });
              }}
              aria-describedby="agent-id-help" className={`${inputClass} max-w-md disabled:bg-panel`} />
            <p id="agent-id-help" className={help}>
              {isNew
                ? "Usado nos registros e no endereço da página. Não muda depois de criado."
                : "O código não muda depois de criado."}
            </p>
          </div>
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-steps" className={fieldLabel}>Máximo de passos por tarefa</label>
            <input id="agent-steps" value={form.maxSteps} inputMode="numeric"
              onChange={(event) => update({ maxSteps: event.target.value })}
              aria-describedby="agent-steps-help" className={`${inputClass} max-w-[8rem]`} />
            <p id="agent-steps-help" className={help}>
              Cada passo é uma resposta do modelo. De 1 a {MAX_STEPS}. A tarefa para quando chega no limite.
            </p>
          </div>
          <div className="flex flex-col gap-2">
            <label htmlFor="agent-escalate" className={fieldLabel}>Modelo de reserva</label>
            <select id="agent-escalate" value={form.escalateTo}
              onChange={(event) => update({ escalateTo: event.target.value as Tier | "" })}
              aria-describedby="agent-escalate-help" className={`${inputClass} max-w-md`}>
              <option value="">Nunca usar um modelo maior</option>
              {tiersAbove(form.tier).map((tier) => (
                <option key={tier} value={tier}>Pode usar até: {TIER_LABELS[tier].label}</option>
              ))}
            </select>
            <p id="agent-escalate-help" className={help}>
              Se o serviço de IA estiver sobrecarregado ou o modelo errar seguidamente, a tarefa pode passar para um
              modelo maior, que custa mais. O limite de gasto continua valendo.
            </p>
          </div>
        </div>
      </details>

      {error ? <ErrorNote>{error}</ErrorNote> : null}
      {saved ? <InfoNote>Mudanças salvas. Valem para as próximas tarefas e para as que estão esperando.</InfoNote> : null}
      <button type="submit" disabled={busy || !catalog.data} className={`${buttonPrimary} self-start`}>
        {busy ? "Salvando..." : isNew ? "Criar agente" : "Salvar mudanças"}
      </button>
    </form>
  );
}
