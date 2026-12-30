//! Compara el validador con respuestas reales de zod. Se regeneran con `parity/vectors/contracts.mjs`.

use kravn_gateway::contracts::{
    a2a, auth, chat, llm, registry, schema::Issues, settings, sso, users,
};
use serde_json::{Map, Value};

/// Devuelve los textos largos que el generador guardó como `{"$repeat": n}`.
fn unpack(value: &Value) -> Value {
    match value {
        Value::Object(map) if map.contains_key("$repeat") => {
            let n = map["$repeat"].as_u64().unwrap() as usize;
            Value::String("x".repeat(n) + map["$tail"].as_str().unwrap())
        }
        Value::Object(map) => {
            let entries = map.iter().map(|(k, v)| (k.clone(), unpack(v)));
            Value::Object(entries.collect::<Map<_, _>>())
        }
        Value::Array(items) => items.iter().map(unpack).collect(),
        other => other.clone(),
    }
}

fn parse(schema: &str, input: Option<&Value>) -> Result<Value, Issues> {
    match schema {
        "setup" => auth::SETUP.parse(input),
        "login" => auth::LOGIN.parse(input),
        "register" => auth::REGISTER.parse(input),
        "settings" => settings::SETTINGS.parse(input),
        "merge" => settings::AppSettings::default()
            .merged(input.unwrap())
            .map(|s| serde_json::to_value(s).unwrap()),
        "createUser" => users::CREATE_USER.parse(input),
        "updateUser" => users::UPDATE_USER.parse(input),
        "createTeam" => users::CREATE_TEAM.parse(input),
        "updateTeam" => users::UPDATE_TEAM.parse(input),
        "addMember" => users::ADD_MEMBER.parse(input),
        "teamAccess" => users::TEAM_ACCESS.parse(input),
        "createProvider" => llm::CREATE_PROVIDER.parse(input),
        "updateProvider" => llm::UPDATE_PROVIDER.parse(input),
        "testProvider" => llm::TEST_PROVIDER.parse(input),
        "discoverModels" => llm::DISCOVER_MODELS.parse(input),
        "createProject" => chat::CREATE_PROJECT.parse(input),
        "updateProject" => chat::UPDATE_PROJECT.parse(input),
        "addDocument" => chat::ADD_DOCUMENT.parse(input),
        "shareProject" => chat::SHARE_PROJECT.parse(input),
        "createConversation" => chat::CREATE_CONVERSATION.parse(input),
        "updateConversation" => chat::UPDATE_CONVERSATION.parse(input),
        "createAutomation" => chat::CREATE_AUTOMATION.parse(input),
        "updateAutomation" => chat::UPDATE_AUTOMATION.parse(input),
        "createUserPrompt" => chat::CREATE_PROMPT.parse(input),
        "updateUserPrompt" => chat::UPDATE_PROMPT.parse(input),
        "memory" => chat::MEMORY.parse(input),
        "createAgent" => chat::CREATE_AGENT.parse(input),
        "updateAgent" => chat::UPDATE_AGENT.parse(input),
        "message" => chat::POST_MESSAGE.parse(input),
        "testAutomation" => chat::TEST_AUTOMATION.parse(input),
        "a2aSend" => a2a::SEND.parse(input),
        "a2aQuery" => a2a::TASK_QUERY.parse(input),
        "a2aId" => a2a::TASK_ID.parse(input),
        "a2aPush" => a2a::SET_PUSH.parse(input),
        "updateAuthConfig" => sso::UPDATE_AUTH_CONFIG.parse(input),
        "importSamlMetadata" => sso::IMPORT_METADATA.parse(input),
        "createServer" => registry::CREATE_SERVER.parse(input),
        "updateServer" => registry::UPDATE_SERVER.parse(input),
        "createEndpoint" => registry::CREATE_ENDPOINT.parse(input),
        "updateEndpoint" => registry::UPDATE_ENDPOINT.parse(input),
        "createPrompt" => registry::CREATE_PROMPT.parse(input),
        "updatePrompt" => registry::UPDATE_PROMPT.parse(input),
        "previewPrompt" => registry::PREVIEW.parse(input),
        "updatePlugin" => registry::UPDATE_PLUGIN.parse(input),
        "importPlugin" => registry::IMPORT_PLUGIN.parse(input),
        "updateChain" => registry::UPDATE_CHAIN.parse(input),
        "trace" => registry::TRACE.parse(input),
        other => panic!("contrato sin mapear: {other}"),
    }
}

#[test]
fn every_contract_answers_like_zod() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/contracts.json")).unwrap();
    assert!(cases.len() > 60);
    for case in &cases {
        let schema = case["schema"].as_str().unwrap();
        let input = case.get("input").map(unpack);
        let got = parse(schema, input.as_ref());
        match (case.get("output"), got) {
            (Some(expected), Ok(got)) => {
                let expected: Value = serde_json::from_str(expected.as_str().unwrap()).unwrap();
                // Como texto: el orden de las claves también tiene que coincidir.
                assert_eq!(got.to_string(), unpack(&expected).to_string(), "{case}");
            }
            (None, Err(issues)) => {
                assert_eq!(
                    issues.to_string(),
                    case["message"].as_str().unwrap(),
                    "{case}"
                )
            }
            (_, got) => panic!("{case}\nRust respondió {got:?}"),
        }
    }
}
