/**
 * The agent builder's rules, kept out of the components so they are tested
 * without a browser. The server checks the same rules again; these only give
 * a clear message before anything is sent.
 */
import { parseMoney } from "./format";
import type { AgentDetail, Tier, ToolEntry } from "./types";

export const INSTRUCTIONS_MAX_CHARS = 8000;
export const NAME_MAX_CHARS = 100;
export const DESCRIPTION_MAX_CHARS = 500;
export const MAX_STEPS = 30;
export const DEFAULT_STEPS = 8;
/** US$ 100, the most one task may be given. */
const MAX_TASK_BUDGET_MICROS = 100_000_000;

export const TIERS: Tier[] = ["small", "standard", "large"];

export const TIER_LABELS: Record<Tier, { label: string; help: string }> = {
  small: { label: "Rápido e barato", help: "Para tarefas simples e repetidas." },
  standard: { label: "Equilibrado", help: "Bom para a maior parte das tarefas." },
  large: { label: "Mais capaz", help: "Para tarefas difíceis. Custa mais por tarefa." },
};

/** Tiers above the given one: the only ones an agent may move up to. */
export function tiersAbove(tier: Tier): Tier[] {
  return TIERS.slice(TIERS.indexOf(tier) + 1);
}

export type BuilderForm = {
  id: string;
  displayName: string;
  description: string;
  instructions: string;
  tier: Tier;
  /** As typed, "0,50". */
  budget: string;
  tools: string[];
  approvalTools: string[];
  maxSteps: string;
  escalateTo: Tier | "";
};

export type Template = {
  key: string;
  title: string;
  summary: string;
  form: Omit<BuilderForm, "id" | "budget" | "maxSteps" | "escalateTo">;
};

/** Starting points. Every field stays editable after choosing one. */
export const TEMPLATES: Template[] = [
  {
    key: "blank",
    title: "Começar do zero",
    summary: "Um agente sem ferramentas. Você escreve tudo.",
    form: { displayName: "", description: "", instructions: "", tier: "standard", tools: [], approvalTools: [] },
  },
  {
    key: "support",
    title: "Atendimento ao cliente",
    summary: "Escreve respostas para mensagens de clientes, no tom da empresa.",
    form: {
      displayName: "Atendimento",
      description: "Escreve respostas para mensagens de clientes.",
      instructions: [
        "Você escreve respostas para mensagens de clientes da empresa.",
        "Responda em português do Brasil, com frases curtas, educadas e diretas.",
        "Nunca prometa reembolso, desconto, prazo ou qualquer coisa que dependa de uma pessoa da empresa: diga que a equipe vai confirmar.",
        "Se a mensagem trouxer dados pessoais (documentos, cartões, senhas), não repita esses dados na resposta.",
        "No fim, diga em uma linha se o caso precisa de uma pessoa e por quê.",
      ].join("\n"),
      tier: "small",
      tools: ["get_time"],
      approvalTools: [],
    },
  },
  {
    key: "data",
    title: "Contas e planilhas",
    summary: "Faz contas e confere números rodando Python num ambiente isolado.",
    form: {
      displayName: "Analista de números",
      description: "Faz contas, confere totais e explica o resultado.",
      instructions: [
        "Você faz contas e confere números para a equipe.",
        "Use a ferramenta de Python para qualquer conta com mais de dois números; não faça contas de cabeça.",
        "Mostre o resultado primeiro, depois explique em português simples como chegou nele.",
        "Se faltar um dado, diga qual é em vez de supor um valor.",
      ].join("\n"),
      tier: "standard",
      tools: ["get_time", "run_python"],
      approvalTools: [],
    },
  },
  {
    key: "review",
    title: "Revisor de textos",
    summary: "Corrige e melhora textos sem mudar o sentido.",
    form: {
      displayName: "Revisor",
      description: "Corrige ortografia e deixa textos mais claros.",
      instructions: [
        "Você revisa textos da equipe.",
        "Corrija ortografia, gramática e pontuação, e deixe frases longas mais claras.",
        "Não mude o sentido, os números, os nomes nem o tom do texto.",
        "Entregue o texto revisado e, depois, uma lista curta do que mudou.",
      ].join("\n"),
      tier: "small",
      tools: [],
      approvalTools: [],
    },
  },
];

export function emptyForm(template: Template = TEMPLATES[0]): BuilderForm {
  return {
    ...template.form,
    tools: [...template.form.tools],
    approvalTools: [...template.form.approvalTools],
    id: slugify(template.form.displayName),
    budget: "0,50",
    maxSteps: String(DEFAULT_STEPS),
    escalateTo: "",
  };
}

/** "0,50" for 500000: the way people type amounts in the form. */
export function budgetText(micros: number): string {
  return (Math.max(micros, 10_000) / 1_000_000).toFixed(2).replace(".", ",");
}

/** The form for an agent that already exists. */
export function formFromAgent(agent: AgentDetail): BuilderForm {
  return {
    id: agent.id,
    displayName: agent.display_name,
    description: agent.description,
    instructions: agent.settings.instructions,
    tier: agent.tier,
    budget: budgetText(agent.task_budget_micros),
    tools: [...agent.settings.tools],
    approvalTools: [...agent.settings.approval_tools],
    maxSteps: String(agent.settings.max_steps),
    escalateTo: agent.settings.escalate_to ?? "",
  };
}

/**
 * An agent id from its name: lower case letters, digits and hyphens, no
 * accents, at most 64 characters. Empty when nothing usable is left.
 */
export function slugify(name: string): string {
  return name
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64)
    .replace(/-+$/g, "");
}

export function validId(id: string): boolean {
  return /^[A-Za-z0-9_-]{1,128}$/.test(id);
}

/** Turns a tool on or off. Turning it off also drops its approval. */
export function toggleTool(form: BuilderForm, name: string, on: boolean): BuilderForm {
  const tools = on ? [...new Set([...form.tools, name])] : form.tools.filter((tool) => tool !== name);
  return { ...form, tools, approvalTools: form.approvalTools.filter((tool) => tools.includes(tool)) };
}

export function toggleApproval(form: BuilderForm, name: string, on: boolean): BuilderForm {
  if (on && !form.tools.includes(name)) {
    return form;
  }
  const approvalTools = on
    ? [...new Set([...form.approvalTools, name])]
    : form.approvalTools.filter((tool) => tool !== name);
  return { ...form, approvalTools };
}

/** A new tier also drops an escalation that would no longer be above it. */
export function changeTier(form: BuilderForm, tier: Tier): BuilderForm {
  const escalateTo = form.escalateTo && tiersAbove(tier).includes(form.escalateTo) ? form.escalateTo : "";
  return { ...form, tier, escalateTo };
}

export type Payload = {
  id: string;
  display_name: string;
  description: string;
  instructions: string;
  tier: Tier;
  task_budget_micros: number;
  tools: string[];
  approval_tools: string[];
  max_steps: number;
  escalate_to: Tier | null;
};

/**
 * Checks the form and builds what the server receives, or the first problem
 * in plain Portuguese. Tools not in the catalog are dropped; irreversible
 * tools always ask, so they never go in the approval list.
 */
export function buildPayload(form: BuilderForm, catalog: ToolEntry[]): { payload: Payload } | { error: string } {
  const displayName = form.displayName.trim();
  if (displayName.length === 0) {
    return { error: "Dê um nome ao agente." };
  }
  if ([...displayName].length > NAME_MAX_CHARS) {
    return { error: `O nome pode ter no máximo ${NAME_MAX_CHARS} caracteres.` };
  }
  const description = form.description.trim();
  if ([...description].length > DESCRIPTION_MAX_CHARS) {
    return { error: `A descrição pode ter no máximo ${DESCRIPTION_MAX_CHARS} caracteres.` };
  }
  const instructions = form.instructions.trim();
  if ([...instructions].length > INSTRUCTIONS_MAX_CHARS) {
    return { error: `As instruções podem ter no máximo ${INSTRUCTIONS_MAX_CHARS} caracteres.` };
  }
  if (!validId(form.id)) {
    return { error: "O código do agente usa só letras sem acento, números, '-' ou '_' (até 128)." };
  }
  const budget = parseMoney(form.budget);
  if (budget === null || budget > MAX_TASK_BUDGET_MICROS) {
    return { error: "O limite por tarefa deve ser um valor entre US$ 0,01 e US$ 100,00, como 0,50." };
  }
  const steps = Number(form.maxSteps);
  if (!Number.isInteger(steps) || steps < 1 || steps > MAX_STEPS) {
    return { error: `O número de passos deve ser de 1 a ${MAX_STEPS}.` };
  }
  if (form.escalateTo && !tiersAbove(form.tier).includes(form.escalateTo)) {
    return { error: "O modelo de reserva precisa ser maior que o modelo do agente." };
  }
  const known = new Map(catalog.map((tool) => [tool.name, tool]));
  const tools = catalog.map((tool) => tool.name).filter((name) => form.tools.includes(name));
  const approval = tools.filter((name) => form.approvalTools.includes(name) && !known.get(name)?.irreversible);
  return {
    payload: {
      id: form.id,
      display_name: displayName,
      description,
      instructions,
      tier: form.tier,
      task_budget_micros: budget,
      tools,
      approval_tools: approval,
      max_steps: steps,
      escalate_to: form.escalateTo || null,
    },
  };
}

/** The fields an edit sends: everything but the id, which never changes. */
export function changeFrom(payload: Payload): Omit<Payload, "id"> {
  const { id: _id, ...change } = payload;
  void _id;
  return change;
}
