"use client";

import { PasswordForm } from "@/components/password-form";
import { TelegramLink } from "@/components/telegram-link";
import { PageTitle } from "@/components/ui";

export default function AccountPage() {
  return (
    <>
      <PageTitle subtitle="Seu Telegram e sua senha.">Minha conta</PageTitle>
      <section className="flex flex-col gap-4" aria-labelledby="telegram-title">
        <h2 id="telegram-title" className="text-[28px] font-bold">Telegram</h2>
        <TelegramLink />
      </section>
      <section className="flex flex-col gap-4" aria-labelledby="password-title">
        <h2 id="password-title" className="text-[28px] font-bold">Senha</h2>
        <PasswordForm />
      </section>
    </>
  );
}
