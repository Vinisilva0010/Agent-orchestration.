import { expect, test, type Page } from "@playwright/test";

// The account created by scripts/e2e-stack.sh in its throwaway database.
const ADMIN_EMAIL = "admin@e2e.test";
const ADMIN_PASSWORD = "e2e administrator passphrase";

const suffix = Date.now().toString(36);
const agentName = `Construtor ${suffix}`;
const agentId = `construtor-${suffix}`;

function watchConsole(page: Page): string[] {
  const problems: string[] = [];
  page.on("console", (message) => {
    if (message.type() === "error") problems.push(message.text());
  });
  page.on("pageerror", (error) => problems.push(error.message));
  return problems;
}

async function signIn(page: Page) {
  await page.goto("/login");
  await page.getByLabel("E-mail").fill(ADMIN_EMAIL);
  await page.getByLabel("Senha").fill(ADMIN_PASSWORD);
  await page.getByRole("button", { name: "Entrar" }).click();
  await expect(page).toHaveURL("/");
}

async function sendTask(page: Page, text: string) {
  await page.goto(`/agentes/${agentId}`);
  await page.getByLabel("O que o agente deve fazer?").fill(text);
  await page.getByRole("button", { name: "Enviar tarefa" }).click();
  await expect(page.getByText("Tarefa enviada.")).toBeVisible();
}

test.describe.serial("agent builder", () => {
  test("an administrator builds an agent from a template", async ({ page }) => {
    const problems = watchConsole(page);
    await signIn(page);
    await page.getByRole("link", { name: "Agentes", exact: true }).click();
    await page.getByRole("link", { name: "Criar agente" }).click();

    await page.getByRole("radio", { name: /Contas e planilhas/ }).check();
    await expect(page.getByLabel("Nome")).toHaveValue("Analista de números");
    await page.getByLabel("Nome").fill(agentName);
    await expect(page.getByLabel("Explique o trabalho como explicaria para uma pessoa nova na equipe"))
      .toHaveValue(/Use a ferramenta de Python/);

    // Keep only the clock tool, and make it ask a person first.
    await page.getByRole("checkbox", { name: "Rodar um programa em Python" }).uncheck();
    await expect(page.getByRole("checkbox", { name: "Ver a hora" })).toBeChecked();
    await page.getByRole("checkbox", { name: "Pedir aprovação de uma pessoa antes de cada uso" }).check();
    await page.getByRole("radio", { name: /Rápido e barato/ }).check();
    await page.getByLabel("Limite de gasto por tarefa (US$)").fill("1,00");
    await page.getByText("Opções avançadas").click();
    await expect(page.getByLabel("Código do agente")).toHaveValue(agentId);

    await page.getByRole("button", { name: "Criar agente" }).click();
    await expect(page).toHaveURL(new RegExp(`/agentes/${agentId}/editar\\?criado=1$`));
    await expect(page.getByText("Agente criado.")).toBeVisible();
    await expect(page.getByRole("heading", { name: "Quem pode usar" })).toBeVisible();

    await page.goto(`/agentes/${agentId}`);
    await page.getByText("Como este agente trabalha").click();
    await expect(page.getByText("pede aprovação antes de cada uso")).toBeVisible();
    await expect(page.getByText(/Use a ferramenta de Python/)).toBeVisible();
    expect(problems).toEqual([]);
  });

  test("a tool the administrator marked waits for approval", async ({ page }) => {
    const problems = watchConsole(page);
    await signIn(page);
    await sendTask(page, "Que horas são? [mock:tool:get_time]");
    await page.goto("/aprovacoes");
    const card = page.getByRole("listitem").filter({ hasText: "Que horas são?" });
    await expect(card.getByText("Consulta a hora atual. Não muda nada.")).toBeVisible();
    await expect(card.getByText("Ação sem volta")).toHaveCount(0);
    await card.getByRole("button", { name: "Aprovar" }).click();
    await expect(card).toHaveCount(0);

    await page.goto(`/agentes/${agentId}`);
    await page.getByRole("button", { name: /Que horas são/ }).click();
    const activity = page.getByRole("region", { name: "O que o agente fez" });
    await expect(activity.getByText("Feito")).toBeVisible();
    expect(problems).toEqual([]);
  });

  test("a tool taken away can no longer be used", async ({ page }) => {
    const problems = watchConsole(page);
    await signIn(page);
    await page.goto(`/agentes/${agentId}/editar`);
    await page.getByRole("checkbox", { name: "Ver a hora" }).uncheck();
    await page.getByRole("button", { name: "Salvar mudanças" }).click();
    await expect(page.getByText("Mudanças salvas.")).toBeVisible();

    await sendTask(page, "Hora de novo [mock:tool:get_time]");
    await page.getByRole("button", { name: /Hora de novo/ }).click();
    await expect(page.getByRole("button", { name: /Concluída[\s\S]*Hora de novo/ })).toBeVisible();
    await expect(page.getByRole("region", { name: "O que o agente fez" }).getByText("Feito")).toHaveCount(0);
    expect(problems).toEqual([]);
  });
});
