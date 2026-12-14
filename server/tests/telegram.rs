//! The Telegram bot: linking, the same rules as the web interface, news of
//! tasks, and the Bot API client keeping its token out of errors.

mod common;

use axum::http::{Method, StatusCode};
use common::{Setup, as_test, call, create_agent, grant, server_pool, setup};
use engine::store::{ClaimedTask, RunStore};
use secrecy::SecretString;
use serde_json::{Value, json};
use server::telegram::{Bot, BotApi, Chat, IncomingMessage};
use sqlx::PgPool;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const CHAT: i64 = 424_242;
const TOKEN: &str = "123456789:AAEhBOweik6ad9r_QXMENQjcrGbqCr4K-Ka";

fn text(chat_id: i64, body: &str) -> IncomingMessage {
    IncomingMessage {
        message_id: 1,
        chat: Chat {
            id: chat_id,
            kind: "private".to_string(),
        },
        text: Some(body.to_string()),
        reply_to_message: None,
    }
}

fn reply(chat_id: i64, body: &str, to: i64) -> IncomingMessage {
    let mut answered = text(chat_id, "");
    answered.message_id = to;
    let mut message = text(chat_id, body);
    message.reply_to_message = Some(Box::new(answered));
    message
}

async fn code_for(setup: &Setup, cookie: &str) -> String {
    let (status, body) = call(&setup.app, Method::POST, "/api/me/telegram", cookie, None).await;
    assert_eq!(status, StatusCode::CREATED);
    body["code"].as_str().unwrap().to_string()
}

async fn linked_bot(pool: &PgPool, setup: &Setup) -> Bot {
    let bot = Bot::new(server_pool(pool).await, "https://agents.example.com");
    let code = code_for(setup, &setup.alice.cookie).await;
    let answer = bot
        .handle(&text(CHAT, &format!("/vincular {code}")))
        .await
        .unwrap();
    assert!(answer.starts_with("Pronto"), "{answer}");
    bot
}

#[sqlx::test(migrations = false)]
async fn a_chat_is_linked_once_with_a_fresh_code_and_strangers_get_nothing(pool: PgPool) {
    let setup = setup(&pool).await;
    let bot = Bot::new(server_pool(&pool).await, "https://agents.example.com");

    // Not linked: only help and linking are answered; groups are ignored.
    assert!(bot.handle(&text(CHAT, "faça um resumo")).await.is_none());
    assert!(
        bot.handle(&text(CHAT, "/start"))
            .await
            .unwrap()
            .contains("/vincular")
    );
    let mut group = text(CHAT, "/start");
    group.chat.kind = "group".to_string();
    assert!(bot.handle(&group).await.is_none());

    let (_, status) = call(
        &setup.app,
        Method::GET,
        "/api/me/telegram",
        &setup.alice.cookie,
        None,
    )
    .await;
    assert_eq!(status["linked"], false);

    let code = code_for(&setup, &setup.alice.cookie).await;
    // Spaces, dashes and small letters are fine.
    let typed = format!(
        "/vincular@AgentesBot {}-{}",
        code[..4].to_lowercase(),
        &code[4..]
    );
    assert!(
        bot.handle(&text(CHAT, &typed))
            .await
            .unwrap()
            .starts_with("Pronto")
    );
    let (_, status) = call(
        &setup.app,
        Method::GET,
        "/api/me/telegram",
        &setup.alice.cookie,
        None,
    )
    .await;
    assert_eq!(status["linked"], true);

    // A code works once.
    let other_chat = CHAT + 1;
    let again = bot
        .handle(&text(other_chat, &format!("/vincular {code}")))
        .await
        .unwrap();
    assert!(again.starts_with("Código inválido"), "{again}");

    // A newer code replaces an older one; an expired one never works.
    let old = code_for(&setup, &setup.bob.cookie).await;
    let new = code_for(&setup, &setup.bob.cookie).await;
    assert!(
        bot.handle(&text(other_chat, &format!("/vincular {old}")))
            .await
            .unwrap()
            .starts_with("Código inválido")
    );
    as_test(&pool, "UPDATE telegram_link_codes SET expires_at = now() - interval '1 second' WHERE used_at IS NULL").await;
    assert!(
        bot.handle(&text(other_chat, &format!("/vincular {new}")))
            .await
            .unwrap()
            .starts_with("Código inválido")
    );

    // Guessing is cut off after five wrong codes.
    let guesser = CHAT + 2;
    for _ in 0..5 {
        bot.handle(&text(guesser, "/vincular AAAAAAAA")).await;
    }
    let blocked = bot
        .handle(&text(guesser, "/vincular AAAAAAAA"))
        .await
        .unwrap();
    assert!(blocked.starts_with("Muitos códigos"), "{blocked}");

    // Linking and unlinking are audited; the code itself never is.
    let (status, _) = call(
        &setup.app,
        Method::DELETE,
        "/api/me/telegram",
        &setup.alice.cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let audit: Vec<String> = sqlx::query_scalar("SELECT row_to_json(e)::text FROM audit_events e")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(
        audit
            .iter()
            .any(|event| event.contains("telegram.linked") && event.contains("via telegram"))
    );
    assert!(
        audit
            .iter()
            .any(|event| event.contains("telegram.unlinked"))
    );
    assert!(audit.iter().all(|event| !event.contains(&code)));
    // After unlinking, the chat is a stranger again.
    assert!(bot.handle(&text(CHAT, "faça um resumo")).await.is_none());
}

#[sqlx::test(migrations = false)]
async fn tasks_from_telegram_follow_the_same_rules_as_the_interface(pool: PgPool) {
    let setup = setup(&pool).await;
    create_agent(&setup, "support", 500_000).await;
    create_agent(&setup, "finance", 500_000).await;
    grant(&setup, setup.alice.id, "support", "use").await;
    let bot = linked_bot(&pool, &setup).await;

    // Only agents Alice may use are listed; with one, it is picked for her.
    let list = bot.handle(&text(CHAT, "/agentes")).await.unwrap();
    assert!(
        list.contains("Agent support") && !list.contains("Agent finance"),
        "{list}"
    );
    let sent = bot.handle(&text(CHAT, "Resuma o relatório")).await.unwrap();
    assert!(
        sent.starts_with("Pedido enviado para Agent support"),
        "{sent}"
    );
    let chosen = bot.handle(&text(CHAT, "/agente finance")).await.unwrap();
    assert!(chosen.starts_with("Não achei"), "{chosen}");

    let (agent, task, requested_by, chat): (String, String, i64, i64) = sqlx::query_as(
        "SELECT s.agent_id, s.task, s.requested_by, t.chat_id \
         FROM task_starts s JOIN telegram_tasks t ON t.task_start_id = s.id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (agent.as_str(), task.as_str(), requested_by, chat),
        ("support", "Resuma o relatório", setup.alice.id, CHAT)
    );

    // The pending limit counts tasks from both places.
    for n in 0..4 {
        bot.handle(&text(CHAT, &format!("pedido {n}"))).await;
    }
    let refused = bot.handle(&text(CHAT, "mais um")).await.unwrap();
    assert!(refused.contains("5 pedidos"), "{refused}");

    // A permission taken away, or a disabled account, stops everything.
    as_test(
        &pool,
        "DELETE FROM agent_permissions WHERE agent_id = 'support'",
    )
    .await;
    let none = bot.handle(&text(CHAT, "outro pedido")).await.unwrap();
    assert!(none.contains("Peça acesso"), "{none}");
    as_test(
        &pool,
        "UPDATE users SET disabled_at = now() WHERE email = 'alice@example.com'",
    )
    .await;
    assert!(bot.handle(&text(CHAT, "/agentes")).await.is_none());
}

#[sqlx::test(migrations = false)]
async fn the_chat_hears_the_answer_and_a_reply_continues_the_conversation(pool: PgPool) {
    let setup = setup(&pool).await;
    create_agent(&setup, "support", 500_000).await;
    grant(&setup, setup.alice.id, "support", "use").await;
    let bot = linked_bot(&pool, &setup).await;
    bot.handle(&text(CHAT, "Qual o total?")).await.unwrap();
    assert!(
        bot.pending_notices().await.unwrap().is_empty(),
        "nothing before the engine takes it"
    );

    // The engine takes the request and the run finishes.
    let store = RunStore::new(pool.clone());
    let Some(ClaimedTask::Started { run, .. }) = store.claim_task_start().await.unwrap() else {
        panic!("the task was not claimed");
    };
    sqlx::query(
        "UPDATE engine_runs SET status = 'completed', \
         state = jsonb_set(jsonb_set(state, '{final_text}', '\"O total é 42.\"'), '{messages}', \
               state->'messages' || '[{\"role\": \"assistant\", \"content\": [{\"type\": \"text\", \"text\": \"O total é 42.\"}]}]'::jsonb) \
         WHERE id = $1",
    )
    .bind(&run.id)
    .execute(&pool)
    .await
    .unwrap();

    let notices = bot.pending_notices().await.unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].answer);
    assert!(
        notices[0].text.contains("O total é 42."),
        "{}",
        notices[0].text
    );
    bot.notice_sent(&notices[0], &[900]).await.unwrap();
    assert!(
        bot.pending_notices().await.unwrap().is_empty(),
        "each news is told once"
    );

    // Replying to the answer sends a message to the same run.
    let answer = bot
        .handle(&reply(CHAT, "E sem impostos?", 900))
        .await
        .unwrap();
    assert!(answer.starts_with("Mensagem enviada"), "{answer}");
    let (run_id, kind, payload): (String, String, Value) =
        sqlx::query_as("SELECT run_id, kind, payload FROM run_requests")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (run_id.as_str(), kind.as_str()),
        (run.id.as_str(), "message")
    );
    assert_eq!(payload, json!({ "text": "E sem impostos?" }));

    // A new answer in the same run is news again.
    sqlx::query(
        "UPDATE engine_runs SET state = jsonb_set(state, '{messages}', state->'messages' || \
         '[{\"role\": \"user\", \"content\": []}, {\"role\": \"assistant\", \"content\": []}]'::jsonb) \
         WHERE id = $1",
    )
    .bind(&run.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(bot.pending_notices().await.unwrap().len(), 1);

    // Waiting for approval sends a link, never a way to approve.
    sqlx::query("UPDATE engine_runs SET status = 'awaiting_approval' WHERE id = $1")
        .bind(&run.id)
        .execute(&pool)
        .await
        .unwrap();
    let notices = bot.pending_notices().await.unwrap();
    assert!(
        notices[0]
            .text
            .contains("https://agents.example.com/aprovacoes")
    );
    assert!(!notices[0].answer);

    // Once the chat is unlinked, nothing more is sent there.
    let (status, _) = call(
        &setup.app,
        Method::DELETE,
        "/api/me/telegram",
        &setup.alice.cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bot.pending_notices().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_bot_api_sends_plain_text_and_keeps_the_token_out_of_errors() {
    let telegram = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("/bot{TOKEN}/sendMessage")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "ok": true, "result": { "message_id": 77 } })),
        )
        .mount(&telegram)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/bot{TOKEN}/getMe")))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({ "ok": false, "description": "Unauthorized" })),
        )
        .mount(&telegram)
        .await;
    let api = BotApi::new(&telegram.uri(), SecretString::from(TOKEN.to_string())).unwrap();

    assert_eq!(api.send(CHAT, "*não* é markdown").await.unwrap(), 77);
    let request = &telegram.received_requests().await.unwrap()[0];
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["text"], "*não* é markdown");
    assert!(body.get("parse_mode").is_none());

    let error = api.username().await.unwrap_err();
    assert!(!error.contains(TOKEN) && !error.contains("AAEh"), "{error}");
    let unreachable =
        BotApi::new("http://127.0.0.1:9", SecretString::from(TOKEN.to_string())).unwrap();
    let error = unreachable.send(CHAT, "oi").await.unwrap_err();
    assert!(!error.contains("AAEh"), "{error}");
}
