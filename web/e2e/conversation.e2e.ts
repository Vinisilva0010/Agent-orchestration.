import { expect, test, type Page } from "@playwright/test";

// The account created by scripts/e2e-stack.sh in its throwaway database.
const ADMIN_EMAIL = "admin@e2e.test";
const ADMIN_PASSWORD = "e2e administrator passphrase";

const agentId = `conversa-${Date.now().toString(36)}`;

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

test.describe.serial("conversation", () => {
  test.beforeAll(async ({ browser }) => {
    const page = await browser.newPage();
    await signIn(page);
    const origin = new URL(page.url()).origin;
    const response = await page.request.post("/api/agents", {
      data: { id: agentId, display_name: `Conversa ${agentId}`, tier: "small", task_budget_micros: 2_000_000 },
      headers: { Origin: origin },
    });
    expect(response.ok()).toBeTruthy();
    await page.close();
  });

  test("a person answers the agent and the same task goes on", async ({ page }) => {
    const problems = watchConsole(page);
    await signIn(page);
    await page.goto(`/agentes/${agentId}`);
    await page.getByLabel("O que o agente deve fazer?").fill("Primeira pergunta");
    await page.getByRole("button", { name: "Enviar tarefa" }).click();
    await expect(page.getByRole("button", { name: /Concluída[\s\S]*Primeira pergunta/ })).toBeVisible();
    await page.getByRole("button", { name: /Primeira pergunta/ }).click();

    const conversation = page.getByRole("region", { name: "Conversa" });
    await expect(conversation.getByText("Agente", { exact: true })).toHaveCount(1);
    await conversation.getByLabel("Responder ao agente").fill("Segunda pergunta");
    await conversation.getByRole("button", { name: "Enviar resposta" }).click();

    await expect(conversation.getByText("Segunda pergunta")).toBeVisible();
    await expect(conversation.getByText("Agente", { exact: true })).toHaveCount(2);
    await expect(conversation.getByText("Mensagem", { exact: true })).toHaveCount(1);
    // Still one task: the answer continued it.
    await expect(page.getByRole("button", { name: /Primeira pergunta/ })).toHaveCount(1);
    await expect(conversation.getByLabel("Responder ao agente")).toBeVisible();
    expect(problems).toEqual([]);
  });

  test("the account page explains Telegram and changes the password form", async ({ page }) => {
    const problems = watchConsole(page);
    await signIn(page);
    await page.getByRole("link", { name: "Minha conta" }).click();
    await expect(page.getByRole("heading", { name: "Telegram" })).toBeVisible();
    // The e2e stack runs no bot.
    await expect(page.getByText("O Telegram ainda não foi ligado neste espaço de trabalho.")).toBeVisible();
    await page.getByLabel("Senha atual").fill("x");
    await page.getByLabel("Nova senha (pelo menos 15 caracteres)").fill("curta");
    await page.getByLabel("Repita a nova senha").fill("curta");
    await page.getByRole("button", { name: "Trocar senha" }).click();
    await expect(page.getByText("pelo menos 15 caracteres. Uma frase")).toBeVisible();
    expect(problems).toEqual([]);
  });
});
