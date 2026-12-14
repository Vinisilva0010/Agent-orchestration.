import { describe, expect, it } from "vitest";
import {
  TEMPLATES,
  budgetText,
  buildPayload,
  changeFrom,
  changeTier,
  emptyForm,
  formFromAgent,
  slugify,
  tiersAbove,
  toggleApproval,
  toggleTool,
} from "./builder";
import type { AgentDetail, ToolEntry } from "./types";

const CATALOG: ToolEntry[] = [
  { name: "get_time", irreversible: false, needs_sandbox: false },
  { name: "run_python", irreversible: false, needs_sandbox: true },
  { name: "archive_report", irreversible: true, needs_sandbox: false },
];

function payloadOf(result: ReturnType<typeof buildPayload>) {
  if ("error" in result) {
    throw new Error(result.error);
  }
  return result.payload;
}

describe("slugify", () => {
  it("makes a valid id from a Portuguese name", () => {
    expect(slugify("Atendimento ao Cliente — São Paulo!")).toBe("atendimento-ao-cliente-sao-paulo");
    expect(slugify("   ")).toBe("");
    expect(slugify("a".repeat(80))).toHaveLength(64);
  });
});

describe("templates", () => {
  it("only use tools of the catalog and produce valid agents", () => {
    for (const template of TEMPLATES.filter((entry) => entry.key !== "blank")) {
      const payload = payloadOf(buildPayload(emptyForm(template), CATALOG));
      expect(payload.tools.every((name) => CATALOG.some((tool) => tool.name === name))).toBe(true);
      expect(payload.instructions.length).toBeGreaterThan(0);
    }
  });

  it("start from a copy, so editing one form never changes the template", () => {
    const form = toggleTool(emptyForm(TEMPLATES[2]), "get_time", false);
    expect(form.tools).toEqual(["run_python"]);
    expect(TEMPLATES[2].form.tools).toEqual(["get_time", "run_python"]);
  });
});

describe("tools and approvals", () => {
  it("dropping a tool drops its approval, and approval needs the tool", () => {
    let form = toggleTool(emptyForm(), "get_time", true);
    form = toggleApproval(form, "get_time", true);
    expect(form.approvalTools).toEqual(["get_time"]);
    form = toggleTool(form, "get_time", false);
    expect(form.approvalTools).toEqual([]);
    expect(toggleApproval(form, "run_python", true).approvalTools).toEqual([]);
  });

  it("sends tools in catalog order and never lists irreversible ones as approvals", () => {
    let form = { ...emptyForm(), displayName: "X", id: "x" };
    form = toggleTool(form, "archive_report", true);
    form = toggleTool(form, "get_time", true);
    form = { ...form, approvalTools: ["archive_report", "get_time", "unknown"], tools: [...form.tools, "unknown"] };
    const payload = payloadOf(buildPayload(form, CATALOG));
    expect(payload.tools).toEqual(["get_time", "archive_report"]);
    expect(payload.approval_tools).toEqual(["get_time"]);
  });
});

describe("tiers", () => {
  it("only offers larger models as a fallback and clears one that no longer fits", () => {
    expect(tiersAbove("small")).toEqual(["standard", "large"]);
    expect(tiersAbove("large")).toEqual([]);
    const form = { ...emptyForm(), escalateTo: "standard" as const };
    expect(changeTier(form, "small").escalateTo).toBe("standard");
    expect(changeTier(form, "standard").escalateTo).toBe("");
  });
});

describe("buildPayload", () => {
  const good = { ...emptyForm(), displayName: "Suporte", id: "suporte", budget: "1,25", maxSteps: "10" };

  it("builds what the server expects", () => {
    expect(payloadOf(buildPayload({ ...good, escalateTo: "large", tier: "small" }, CATALOG))).toEqual({
      id: "suporte",
      display_name: "Suporte",
      description: "",
      instructions: "",
      tier: "small",
      task_budget_micros: 1_250_000,
      tools: [],
      approval_tools: [],
      max_steps: 10,
      escalate_to: "large",
    });
  });

  it("explains each problem in plain words", () => {
    const cases: [Partial<typeof good>, RegExp][] = [
      [{ displayName: " " }, /nome/],
      [{ id: "com espaço" }, /código/],
      [{ budget: "0" }, /limite/],
      [{ budget: "100,01" }, /limite/],
      [{ maxSteps: "31" }, /passos/],
      [{ maxSteps: "2.5" }, /passos/],
      [{ instructions: "a".repeat(8001) }, /instruções/],
      [{ tier: "large", escalateTo: "standard" }, /reserva/],
    ];
    for (const [change, message] of cases) {
      const result = buildPayload({ ...good, ...change }, CATALOG);
      expect("error" in result && result.error, JSON.stringify(change)).toMatch(message);
    }
  });

  it("an edit never sends the id", () => {
    expect(changeFrom(payloadOf(buildPayload(good, CATALOG)))).not.toHaveProperty("id");
  });
});

describe("formFromAgent", () => {
  it("loads an existing agent back into the form", () => {
    const agent: AgentDetail = {
      id: "suporte",
      display_name: "Suporte",
      description: "Responde clientes.",
      tier: "small",
      task_budget_micros: 500_000,
      archived: false,
      waiting: 0,
      running: 0,
      month_spent_micros: 0,
      month_limit_micros: null,
      can_use: true,
      can_manage: true,
      settings: { instructions: "Seja breve.", tools: ["get_time"], approval_tools: [], max_steps: 8, escalate_to: null },
    };
    const form = formFromAgent(agent);
    expect(form).toMatchObject({ id: "suporte", budget: "0,50", tools: ["get_time"], escalateTo: "", maxSteps: "8" });
    expect(payloadOf(buildPayload(form, CATALOG)).task_budget_micros).toBe(500_000);
    expect(budgetText(1)).toBe("0,01");
  });
});
