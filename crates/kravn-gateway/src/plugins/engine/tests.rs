use super::*;
use crate::db::testing::stores;
use crate::plugins::api::{Reply, Request};
use crate::plugins::manager::{Parts, Plugins, GLOBAL};
use crate::plugins::sdk::Actor;
use futures_util::future::join_all;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use time::OffsetDateTime;

/// Un host que contesta con lo que le piden.
#[derive(Default)]
struct Mirror {
    now: AtomicUsize,
}

#[async_trait]
impl Host for Mirror {
    async fn send(&self, request: Request) -> Result<Reply> {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(now <= 64, "demasiados pedidos a la vez");
        let wait = if request.url.contains("lento") {
            100
        } else {
            1
        };
        tokio::time::sleep(Duration::from_millis(wait)).await;
        self.now.fetch_sub(1, Ordering::SeqCst);
        if request.url.contains("prohibido") {
            bail!("Address '127.0.0.1' is a private, reserved or metadata address.");
        }
        if request.url.contains("nunca") {
            std::future::pending::<()>().await;
        }
        let headers: Vec<_> = request.headers.iter().map(|(k, v)| json!([k, v])).collect();
        let body = request
            .body
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let seen = json!({
            "method": request.method, "url": request.url, "headers": headers, "body": body,
            "redirect": format!("{:?}", request.redirect), "strict": request.strict,
        });
        let mut reply = Reply {
            status: if request.url.contains("falta") {
                404
            } else {
                200
            },
            body: seen.to_string().into_bytes(),
            ..Reply::default()
        };
        if request.url.contains("bytes") {
            reply.body = vec![0, 255, 10, 195];
        }
        let kind = "application/json".parse().unwrap();
        reply.headers.insert("content-type", kind);
        Ok(reply)
    }
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH
    }
    fn random(&self, bytes: usize) -> Vec<u8> {
        vec![7; bytes]
    }
}

const FAST: Limits = Limits {
    memory: 32 << 20,
    burst: Duration::from_millis(300),
    call: Duration::from_millis(1500),
};

async fn load(source: &str) -> Result<Code> {
    let engine = Engine::new(Arc::new(Mirror::default()), Arc::default(), FAST);
    engine.load(source).await
}

/// Una herramienta por función: `{ nombre: (args, ctx) => … }`. Lo que devuelve es la respuesta.
async fn server(tools: &str) -> Arc<dyn Server> {
    let source = format!(
        "const tools = {{ {tools} }};
        export default {{ manifest: {{ id: 'prueba', name: 'P', type: 'mcp-server' }}, server: {{
            listTools: () => Object.keys(tools).map((name) => ({{ name }})),
            callTool: async (name, args, config, ctx) => ({{ content: [{{ type: 'text', text: JSON.stringify((await tools[name](args, ctx)) ?? null) }}] }}),
        }} }};"
    );
    match load(&source).await.unwrap() {
        Code::Server(server) => server,
        Code::Hook(_) => unreachable!(),
    }
}

async fn hook(hooks: &str) -> Arc<dyn Hook> {
    let source = format!(
        "export default {{ manifest: {{ id: 'gancho', name: 'G', type: 'hook' }}, hooks: {{ {hooks} }} }};"
    );
    match load(&source).await.unwrap() {
        Code::Hook(hook) => hook,
        Code::Server(_) => unreachable!(),
    }
}

async fn call(server: &Arc<dyn Server>, tool: &str, args: Value) -> Result<Value> {
    let args = args.as_object().unwrap();
    let result = server
        .call(tool, args, &Config::new(), &Call::default())
        .await?;
    Ok(serde_json::from_str(
        result.content[0]["text"].as_str().unwrap(),
    )?)
}

async fn error(server: &Arc<dyn Server>, tool: &str) -> String {
    call(server, tool, json!({})).await.unwrap_err().to_string()
}

fn verdict(result: Result<Verdict>) -> (&'static str, Value) {
    match result {
        Ok(Verdict::Go(content)) => ("value", content),
        Ok(Verdict::Deny(reason)) => ("denied", reason.into()),
        Err(error) => ("error", format!("{error:#}").into()),
    }
}

#[tokio::test]
async fn plugins_do_the_same_as_in_the_typescript() {
    let recorded = include_str!("../../../tests/fixtures/plugins/js-plugins.json");
    let recorded: Value = serde_json::from_str(recorded).unwrap();
    let cases = |name: &str| recorded[name].as_array().unwrap().iter();
    let text = |case: &Value, name: &str| case[name].as_str().unwrap().to_owned();

    for case in cases("load") {
        let source = text(case, "source");
        match load(&source).await {
            Err(error) => assert_eq!(case["error"], format!("{error:#}"), "{source}"),
            Ok(code) => {
                let points = match &code {
                    Code::Hook(hook) => hook.points().iter().map(|p| p.method()).collect(),
                    Code::Server(_) => Vec::new(),
                };
                let found = json!({ "manifest": code.manifest(), "points": points });
                assert_eq!(found, case["value"], "{source}");
            }
        }
    }

    let actor = Actor {
        id: "u1".into(),
        email: "ana@ejemplo.com".into(),
        role: "member".into(),
    };
    let logs: Arc<LogStore> = Arc::default();
    let engine = Engine::new(Arc::new(Mirror::default()), logs.clone(), FAST);
    let mut said = Vec::new();
    let mut loaded = None;
    for case in cases("hooks") {
        let source = text(case, "source");
        if case["turn"] == 0 {
            loaded = Some(engine.load(&source).await.unwrap());
        }
        let Some(Code::Hook(hook)) = &loaded else {
            unreachable!()
        };
        let point = Point::named(&text(case, "point")).unwrap();
        let context = Context {
            server: "s1",
            item: "cosa",
            actor: Some(&actor),
            endpoint: (point != Point::ResolveUser).then_some("e1"),
        };
        let config = case["config"].as_object().unwrap();
        let ran = hook
            .run(point, case["content"].clone(), config, &context)
            .await;
        let (kind, found) = verdict(ran);
        assert!(case.get(kind).is_some(), "{kind} {found} {source}");
        // Lo que dice el propio motor no lleva las mismas palabras.
        if !case[kind].to_string().contains("is not a function") {
            assert_eq!(found.to_string(), case[kind].to_string(), "{source}");
        }
        said.extend(case["logs"].as_array().unwrap().iter().cloned());
    }
    let lines: Vec<_> = logs.recent(100).into_iter().map(|e| e.msg).collect();
    assert_eq!(json!(lines), json!(said));

    for case in cases("servers") {
        let Code::Server(server) = load(&text(case, "source")).await.unwrap() else {
            unreachable!()
        };
        let config = case["config"].as_object().unwrap();
        let args = &case["args"];
        let first = args[0].as_str().unwrap_or_default();
        let empty = Args::new();
        let object = args[1].as_object().unwrap_or(&empty);
        let found = match text(case, "method").as_str() {
            "serverListTools" => server.tools(config).await.map(|t| json!({ "tools": t })),
            "serverListResources" => server
                .resources(config)
                .await
                .map(|r| json!({ "resources": r })),
            "serverListPrompts" => server
                .prompts(config)
                .await
                .map(|p| json!({ "prompts": p })),
            "serverReadResource" => server.read(first, config).await,
            "serverGetPrompt" => server.prompt(first, object, config).await,
            _ => {
                let context = serde_json::from_value(args[2].clone()).unwrap();
                let result = server.call(first, object, config, &context).await;
                result.map(|r| json!(r))
            }
        };
        match found {
            Ok(value) => assert_eq!(value, case["value"], "{case}"),
            Err(error) => assert_eq!(case["error"], error.to_string(), "{case}"),
        }
    }
}

#[tokio::test]
async fn the_example_works_from_the_panel_to_the_logs() {
    for db in stores().await {
        let logs: Arc<LogStore> = Arc::default();
        let engine = Engine::new(Arc::new(Mirror::default()), logs.clone(), FAST);
        let parts = Parts {
            inbox: "/no/existe".into(),
            native: Vec::new(),
            examples: EXAMPLES,
            loader: Arc::new(engine),
        };
        let crypto = crate::crypto::Encryptor::new("clave");
        let plugins = Plugins::new(db.clone(), crypto, logs.clone(), parts);
        plugins.scan().await.unwrap();
        plugins.enable("tool-guard", true).await.unwrap();
        let config = json!({ "deny": ["borrar"] });
        let config = config.as_object().unwrap().clone();
        plugins.configure("tool-guard", config).await.unwrap();
        for point in ["onListTools", "onToolCall", "onToolResult"] {
            let steps = vec![("tool-guard".to_owned(), true)];
            plugins.set_chain(GLOBAL, point, steps).await.unwrap();
        }
        let on = |item| Context {
            server: "s1",
            item,
            ..Context::default()
        };
        let tools = json!([{ "name": "borrar" }, { "name": "leer" }]);
        let shown = plugins.run(Point::ListTools, tools, &on("")).await.unwrap();
        assert_eq!(shown, json!([{ "name": "leer" }]));
        let run = |item| {
            let plugins = &plugins;
            async move { plugins.run(Point::ToolCall, json!({}), &on(item)).await }
        };
        assert_eq!(run("leer").await.unwrap(), json!({}));
        let refused = run("borrar").await.unwrap_err().to_string();
        assert_eq!(refused, "Tool \"borrar\" is blocked by policy.");
        let lines: Vec<_> = logs.recent(10).into_iter().map(|e| e.msg).collect();
        let expected = ["leer", "borrar"].map(|t| format!("[plugin:tool-guard] tool call s1/{t}"));
        assert_eq!(lines, expected);

        // Uno que no carga dice por qué, y no se instala.
        for (source, reason) in [
            (
                "import fs from 'node:fs'; export default {};",
                "Cannot import 'node:fs': a plugin must be a single self-contained module",
            ),
            (
                "await import('lodash'); export default {};",
                "Cannot import 'lodash'",
            ),
            (
                "const fs = require('fs'); export default {};",
                "'require' is not available: plugins run in a sandbox, without Node.js.",
            ),
            (
                "const k = process.env.K; export default {};",
                "'process' is not available",
            ),
            (
                "while (true) {} export default {};",
                "the plugin took too long and was stopped",
            ),
            (
                "await new Promise(() => {}); export default {};",
                "the plugin never answered",
            ),
            ("export default {", "Plugin failed to load: "),
            (
                "export default { manifest: { id: 'tool-guard' } };",
                "invalid_type",
            ),
        ] {
            let error = plugins.import(source).await.unwrap_err().to_string();
            assert!(
                error.starts_with("Plugin failed to load: ") && error.contains(reason),
                "{source}: {error}"
            );
        }
        assert_eq!(plugins.list()["plugins"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_server_can_ask_other_systems_through_the_host() {
    let server = server(
        "json: async () => (await fetch('https://a.com/x?q=á', { method: 'post', body: JSON.stringify({ a: 1 }), headers: { 'X-Key': 'k', 'Content-Type': 'application/json' } })).json(),
        form: async () => (await fetch(new URL('/y', 'https://a.com'), { method: 'PUT', body: new URLSearchParams({ a: 'b c' }), redirect: 'error' })).json(),
        texto: async () => { const r = await fetch('https://a.com/falta'); return [r.ok, r.status, r.headers.get('Content-Type'), r.url, (await r.clone().text()).length > 10, (await r.json()).redirect]; },
        bytes: async () => Array.from(new Uint8Array(await (await fetch('https://a.com/bytes')).arrayBuffer())),
        envia: async () => (await (await fetch('https://a.com', { method: 'POST', body: new Uint8Array([104, 105]) })).json()).body,
        prohibido: () => fetch('http://prohibido/'),
        metodo: () => fetch('https://a.com', { method: 'TRACE' }),
        cuerpo: () => fetch('https://a.com', { body: 'x' }),
        aborta: () => fetch('https://nunca.com', { signal: AbortSignal.timeout(20) }),
        carrera: () => Promise.race([fetch('https://nunca.com'), new Promise((_, no) => setTimeout(() => no(new Error('tarde')), 20))]),
        muchos: async () => (await Promise.all(Array.from({ length: 60 }, (_, i) => fetch('https://lento/' + i).then((r) => r.status)))).length",
    )
    .await;
    let get = |tool: &'static str| {
        let server = &server;
        async move { call(server, tool, json!({})).await.unwrap() }
    };
    let sent = json!({
        "method": "POST", "url": "https://a.com/x?q=%C3%A1", "headers": [["content-type", "application/json"], ["x-key", "k"]],
        "body": "{\"a\":1}", "redirect": "Follow", "strict": false,
    });
    assert_eq!(get("json").await, sent);
    let form = get("form").await;
    let kind = "application/x-www-form-urlencoded;charset=UTF-8";
    assert_eq!(form["headers"], json!([["content-type", kind]]));
    assert_eq!(
        (&form["body"], &form["redirect"], &form["url"]),
        (&json!("a=b+c"), &json!("Error"), &json!("https://a.com/y"))
    );
    let found = json!([
        false,
        404,
        "application/json",
        "https://a.com/falta",
        true,
        "Follow"
    ]);
    assert_eq!(get("texto").await, found);
    assert_eq!(get("bytes").await, json!([0, 255, 10, 195]));
    assert_eq!(get("envia").await, "hi");
    assert_eq!(get("muchos").await, 60);
    let refused = "Address '127.0.0.1' is a private, reserved or metadata address.";
    assert_eq!(error(&server, "prohibido").await, refused);
    assert_eq!(
        error(&server, "metodo").await,
        "'TRACE' is not a method that can be used."
    );
    assert!(error(&server, "cuerpo").await.contains("cannot have body"));
    assert_eq!(
        error(&server, "aborta").await,
        "The operation was aborted due to timeout"
    );
    assert_eq!(error(&server, "carrera").await, "tarde");
}

#[tokio::test]
async fn what_plugins_usually_need_is_there_and_nothing_else() {
    let server = server(
        r#"url: () => { const u = new URL('../b?x=1&y=2#z', 'https://ana:k@a.com:8443/c/d'); u.searchParams.append('x', 'ñ &'); u.searchParams.delete('y'); u.pathname = '/n m'; u.port = '443'; return [u.href, u.origin, u.host, u.username, u.hash, u.searchParams.getAll('x'), String(u), JSON.stringify({ u }), URL.canParse('no'), URL.parse('a:b').href]; },
        malo: () => new URL('no es'),
        params: () => { const p = new URLSearchParams('?a=1&b=2&a=3&c=%zz+x'); p.set('a', 9); p.sort(); return [[...p], p.get('nada'), p.has('b'), p.size, p.toString(), new URLSearchParams({ q: 1 }).toString(), new URLSearchParams([['k', 'v']]).get('k')]; },
        texto: () => { const b = new TextEncoder().encode('ñ😀'); return [Array.from(b), new TextDecoder().decode(b), new TextDecoder().decode(b.buffer), new TextDecoder().decode(b.subarray(0, 2)), new TextDecoder().decode(new Uint8Array([255])), new TextEncoder().encode('\ud800').length]; },
        fatal: () => new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([255])),
        base64: () => [btoa('hola\xff'), atob('aG9sYQ==')],
        azar: () => [crypto.randomUUID(), Array.from(crypto.getRandomValues(new Uint8Array(3))), crypto.getRandomValues(new Uint32Array(1))[0]],
        copia: () => { const o = { a: [1, { d: new Date(5) }], m: new Map([[1, new Set([2])]]), b: new Uint8Array([1, 2]) }; o.yo = o; const c = structuredClone(o); c.a[1].x = 1; return [c.yo === c, c !== o, c.a[1].d.getTime(), c.m.get(1).has(2), Array.from(c.b), o.a[1].x === undefined]; },
        funcion: () => structuredClone({ f() {} }),
        tiempo: async () => { const out = []; setTimeout((x) => out.push(x), 20, 'b'); setTimeout(() => out.push('a'), 1); clearTimeout(setTimeout(() => out.push('no'), 5)); queueMicrotask(() => out.push('0')); await new Promise((r) => setTimeout(r, 40)); return out; },
        nada: () => ['process', 'require', 'Buffer', 'global', 'Deno', 'std', 'os', 'setInterval', 'WebAssembly', 'native', 'Worker'].filter((n) => n in globalThis),
        global: () => Object.keys(globalThis),
        proceso: () => process.env,
        importa: () => import('node:fs'),
        fuera: () => (0, eval)('this.constructor.constructor("return typeof process")()'),
        consola: () => { console.log('a', { b: 1 }, new Error('c')); console.error(undefined); }"#,
    )
    .await;
    for (tool, expected) in [
        (
            "url",
            json!([
                "https://ana:k@a.com/n%20m?x=1&x=%C3%B1+%26#z",
                "https://a.com",
                "a.com",
                "ana",
                "#z",
                ["1", "ñ &"],
                "https://ana:k@a.com/n%20m?x=1&x=%C3%B1+%26#z",
                "{\"u\":\"https://ana:k@a.com/n%20m?x=1&x=%C3%B1+%26#z\"}",
                false,
                "a:b",
            ]),
        ),
        (
            "params",
            json!([
                [["a", "9"], ["b", "2"], ["c", "%zz x"]],
                null,
                true,
                3,
                "a=9&b=2&c=%25zz+x",
                "q=1",
                "v",
            ]),
        ),
        (
            "texto",
            json!([
                [195, 177, 240, 159, 152, 128],
                "ñ😀",
                "ñ😀",
                "ñ",
                "\u{fffd}",
                3
            ]),
        ),
        ("base64", json!(["aG9sYf8=", "hola"])),
        (
            "azar",
            json!([
                "07070707-0707-4707-8707-070707070707",
                [7, 7, 7],
                0x07070707
            ]),
        ),
        ("copia", json!([true, true, 5, true, [1, 2], true])),
        ("tiempo", json!(["0", "a", "b"])),
        ("nada", json!([])),
        ("global", json!(["performance"])),
        ("fuera", json!("undefined")),
        ("consola", json!(null)),
    ] {
        assert_eq!(
            call(&server, tool, json!({})).await.unwrap(),
            expected,
            "{tool}"
        );
    }
    for (tool, expected) in [
        ("malo", "Invalid URL"),
        ("fatal", "The encoded data was not valid for encoding utf-8"),
        (
            "proceso",
            "'process' is not available: plugins run in a sandbox, without Node.js.",
        ),
    ] {
        assert_eq!(error(&server, tool).await, expected);
    }
    assert!(error(&server, "funcion")
        .await
        .contains("could not be cloned"));
    assert!(error(&server, "importa")
        .await
        .starts_with("Cannot import 'node:fs'"));
}

/// Cada forma de pasarse termina en un error, y el plugin sigue sirviendo.
#[tokio::test]
async fn a_plugin_that_goes_too_far_is_stopped_and_starts_again() {
    let server = server(
        "bien: () => 'bien',
        bucle: () => { while (true) {} },
        atrapa: () => { while (true) { try { while (true) {} } catch {} } },
        tareas: () => new Promise(() => { const otra = () => { Promise.resolve().then(otra); }; otra(); }),
        expresion: () => /(?=(a+)+b)/.test('a'.repeat(60)),
        recursion: () => { const f = () => f() + 1; return f(); },
        json: () => { let a = []; for (let i = 0; i < 1e5; i++) a = [a]; return a; },
        memoria: () => { const all = []; while (true) all.push(new Array(1000).fill(7)); },
        textos: () => { let s = 'x'; while (true) s += s; },
        guarda: () => { (globalThis.todo ??= []).push(new Uint8Array(20 << 20)); return todo.length; },
        nunca: () => new Promise(() => {}),
        espera: () => fetch('https://nunca.com'),
        tarde: () => new Promise((r) => setTimeout(r, 60_000)),
        lanza: () => { throw undefined; },
        raro: () => { throw { toString() { throw 1; } }; },
        timers: () => { for (let i = 0; i < 5000; i++) setTimeout(() => {}, 1); },
        circular: () => { const a = {}; a.a = a; return a; }",
    )
    .await;
    for (tool, expected) in [
        ("bucle", "the plugin took too long and was stopped"),
        ("atrapa", "the plugin took too long and was stopped"),
        ("tareas", "the plugin took too long and was stopped"),
        ("expresion", "the plugin took too long and was stopped"),
        ("recursion", "Maximum call stack size exceeded"),
        ("json", ""),
        ("memoria", "out of memory"),
        ("textos", ""),
        (
            "nunca",
            "the plugin never answered: it waits for something that will not happen",
        ),
        ("espera", "the plugin did not answer in 1.5 seconds"),
        ("tarde", "the plugin did not answer in 1.5 seconds"),
        ("lanza", "undefined"),
        ("raro", "the plugin threw something that cannot be shown"),
        ("timers", "too many requests and timers are waiting"),
        ("circular", ""),
    ] {
        for _ in 0..2 {
            let start = Instant::now();
            let found = error(&server, tool).await;
            assert!(found.contains(expected), "{tool}: {found}");
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{tool} {:?}",
                start.elapsed()
            );
            assert_eq!(
                call(&server, "bien", json!({})).await.unwrap(),
                "bien",
                "{tool}"
            );
        }
    }
    // Lo que se guarda entre llamadas llena el lugar: esa falla, y después hay lugar de nuevo.
    let mut counts = Vec::new();
    for _ in 0..4 {
        counts.push(call(&server, "guarda", json!({})).await.ok());
    }
    assert_eq!(counts, [Some(json!(1)), None, Some(json!(1)), None]);
}

/// Quien manda el contenido puede dejar al motor sin memoria o sin tiempo. Eso no apaga el gancho: el pedido se
/// frena, y la respuesta no sale. Un error del plugin sí se saltea.
#[tokio::test]
async fn overloading_the_engine_does_not_turn_a_hook_off() {
    let db = stores().await.remove(0);
    let parts = Parts {
        inbox: "/no/existe".into(),
        native: Vec::new(),
        examples: &[],
        loader: Arc::new(Engine::new(
            Arc::new(Mirror::default()),
            Arc::default(),
            FAST,
        )),
    };
    let crypto = crate::crypto::Encryptor::new("clave");
    let plugins = Plugins::new(db, crypto, Arc::default(), parts);
    let source = "const mirar = (x) => {
        if (x.n === 'falla') throw new Error('se rompió');
        if (x.n === 'cuelga') while (true) {}
        if (x.n === 'espera') return new Promise(() => {});
        if (x.n === 'recursion') return mirar(x);
        if (x.n === 'envuelve') try { mirar({ n: 'recursion' }); } catch (e) { throw new Error('no pude: ' + e.message); }
    };
    export default { manifest: { id: 'guardia', name: 'G', type: 'hook' }, hooks: {
        async onToolCall(ctx) { await mirar(ctx.arguments); },
        async onToolResult(ctx) { await mirar(ctx.result); },
        async onListTools(ctx) { await mirar(ctx.tools); },
    } };";
    plugins.import(source).await.unwrap();
    plugins.enable("guardia", true).await.unwrap();
    for point in ["onListTools", "onToolCall", "onToolResult"] {
        let steps = vec![("guardia".to_owned(), true)];
        plugins.set_chain(GLOBAL, point, steps).await.unwrap();
    }
    let context = Context::default();
    let notice = "Withheld: the 'guardia' plugin could not check this content.";
    let filling = Value::Array(vec![json!({}); 600_000]);
    for content in [
        json!({ "x": filling }),
        json!({ "n": "cuelga" }),
        json!({ "n": "espera" }),
        json!({ "n": "recursion" }),
        json!({ "n": "envuelve" }),
    ] {
        let name = content["n"].clone();
        let run = |point| plugins.run(point, content.clone(), &context);
        let refused = run(Point::ToolCall).await.unwrap_err();
        assert_eq!(refused.to_string(), notice, "{name}");
        let left = run(Point::ToolResult).await.unwrap();
        assert_eq!(left["content"][0]["text"], notice, "{name}");
        assert_eq!(left["isError"], true);
        assert_eq!(run(Point::ListTools).await.unwrap(), json!([]), "{name}");
        let traced = plugins.trace(GLOBAL, "onToolCall", content.clone(), None, None);
        let traced = traced.await.unwrap();
        assert_eq!(traced["denied"]["reason"], notice, "{name}");
    }
    for content in [json!({ "n": "falla" }), json!({ "n": "bien" })] {
        for point in [Point::ToolCall, Point::ToolResult] {
            let same = plugins.run(point, content.clone(), &context).await;
            assert_eq!(same.unwrap(), content);
        }
    }
}

#[tokio::test]
async fn a_hook_that_refused_stays_refused_whatever_happens_next() {
    for after in [
        "throw new Error('x')",
        "while (true) {}",
        "await new Promise(() => {})",
        "ctx.deny('otro')",
        "ctx.arguments = 1n",
    ] {
        let hook = hook(&format!(
            "async onToolCall(ctx) {{ ctx.deny('no'); {after}; }}"
        ))
        .await;
        let ran = hook
            .run(
                Point::ToolCall,
                json!({}),
                &Config::new(),
                &Context::default(),
            )
            .await;
        assert_eq!(verdict(ran), ("denied", json!("no")), "{after}");
    }
    // Medio emoji no se puede escribir: queda marcado, y el gancho no falla.
    let half = hook("onToolCall(ctx) { ctx.arguments = { a: '😀'.slice(0, 1) + 'x' }; }").await;
    let ran = half
        .run(
            Point::ToolCall,
            json!({}),
            &Config::new(),
            &Context::default(),
        )
        .await;
    assert_eq!(verdict(ran), ("value", json!({ "a": "\u{fffd}x" })));
    let silent = hook("onToolCall(ctx) { ctx.deny(); }").await;
    let ran = silent
        .run(
            Point::ToolCall,
            json!({}),
            &Config::new(),
            &Context::default(),
        )
        .await;
    assert_eq!(verdict(ran), ("denied", json!("Blocked by a plugin.")));
}

#[tokio::test]
async fn many_calls_share_one_engine_and_a_bad_one_does_not_drag_the_rest() {
    let server = server(
        "suma: async ({ n }) => { globalThis.total = (globalThis.total ?? 0) + 1; await fetch('https://lento/' + n); return [n, total]; }",
    )
    .await;
    let start = Instant::now();
    let calls = (0..200).map(|n| call(&server, "suma", json!({ "n": n })));
    for (n, result) in join_all(calls).await.into_iter().enumerate() {
        let result = result.unwrap();
        assert_eq!(result[0], n);
    }
    assert_eq!(
        call(&server, "suma", json!({ "n": 0 })).await.unwrap()[1],
        201
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );

    // Una se cuelga mientras las otras esperan: ella falla, y las demás se hacen de nuevo.
    let hook = hook(
        "async onToolCall(ctx) { await new Promise((r) => setTimeout(r, 20)); if (ctx.arguments.n === 7) while (true) {} if (ctx.arguments.n % 2) ctx.deny('impar'); }",
    )
    .await;
    let (config, context) = (Config::new(), Context::default());
    let runs = (0..20).map(|n| hook.run(Point::ToolCall, json!({ "n": n }), &config, &context));
    for (n, ran) in join_all(runs).await.into_iter().enumerate() {
        let expected = match n {
            7 => "error",
            n if n % 2 == 1 => "denied",
            _ => "value",
        };
        assert_eq!(verdict(ran).0, expected, "{n}");
    }
}

#[tokio::test]
async fn a_stuck_plugin_does_not_stop_the_others_nor_see_them() {
    let engine = Engine::new(Arc::new(Mirror::default()), Arc::default(), FAST);
    let source = |id: &str| {
        format!("globalThis.secreto = (globalThis.secreto ?? '') + '{id}'; Array.prototype.ajeno = '{id}';
        export default {{ manifest: {{ id: '{id}', name: 'N', type: 'hook' }}, hooks: {{ onToolCall(ctx) {{
            if (ctx.arguments.cuelga) while (true) {{}}
            ctx.arguments = [globalThis.secreto, [].ajeno];
        }} }} }};")
    };
    let mut hooks = Vec::new();
    for id in ["uno", "dos"] {
        match engine.load(&source(id)).await.unwrap() {
            Code::Hook(hook) => hooks.push(hook),
            Code::Server(_) => unreachable!(),
        }
    }
    let (config, context) = (Config::new(), Context::default());
    let run = |i: usize, content: Value| hooks[i].run(Point::ToolCall, content, &config, &context);
    // Todo en un solo hilo: si el motor lo ocupara, el reloj y el otro plugin quedarían esperando.
    let stuck = run(0, json!({ "cuelga": true }));
    let other = async {
        let start = Instant::now();
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            assert_eq!(
                verdict(run(1, json!({})).await),
                ("value", json!(["dos", "dos"]))
            );
        }
        start.elapsed()
    };
    let (stuck, elapsed) = tokio::join!(stuck, other);
    assert_eq!(verdict(stuck).0, "error");
    assert!(elapsed < Duration::from_millis(250), "{elapsed:?}");
    assert_eq!(
        verdict(run(0, json!({})).await),
        ("value", json!(["uno", "uno"]))
    );
}

/// Con el host de verdad, un plugin no llega a la red interna.
#[tokio::test]
async fn the_outbound_rules_apply_to_plugins() {
    let db = stores().await.remove(0);
    let settings = crate::settings::Settings::load(db).await.unwrap();
    let closed = json!({ "security": { "ssrfAllowPrivateNetworks": false } });
    settings.update(&closed).await.unwrap().unwrap();
    let outbound = crate::outbound::Outbound::new(Arc::new(settings));
    let host = crate::plugins::api::Live(Arc::new(outbound));
    let engine = Engine::new(Arc::new(host), Arc::default(), FAST);
    let source = "export default { manifest: { id: 'red', name: 'R', type: 'mcp-server' }, server: {
        listTools: () => [],
        callTool: async (name) => ({ content: [{ type: 'text', text: await (await fetch(name)).text() }] }),
    } };";
    let Code::Server(server) = engine.load(source).await.unwrap() else {
        unreachable!()
    };
    for (url, reason) in [
        (
            "http://127.0.0.1:1/",
            "private, reserved or metadata address",
        ),
        (
            "http://[::ffff:10.0.0.1]/",
            "private, reserved or metadata address",
        ),
        (
            "http://169.254.169.254/latest/meta-data",
            "private, reserved or metadata address",
        ),
        ("http://metadata.google.internal/", "is blocked"),
        ("file:///etc/passwd", "Only http(s) URLs are allowed."),
    ] {
        let error = error(&server, url).await;
        assert!(error.contains(reason), "{url}: {error}");
    }
}

/// Sin memoria en cualquier punto, el plugin falla y el proceso sigue.
#[tokio::test]
async fn running_out_of_memory_anywhere_is_only_an_error() {
    let programs = [
        "const all = []; while (true) all.push(new Array(100).fill(7));",
        "const m = new Map(); for (let i = 0; ; i++) m.set(i, { i, f: () => i, p: Promise.resolve(i) });",
        "const f = async (n) => { const a = new Uint8Array(1000); await null; return f(n + a.length); }; await f(0);",
        "const c = []; for (;;) c.push(structuredClone({ a: [new Date(), /x/, new Error('x')] }), new URL('https://a.com/?x=1').searchParams);",
        "const r = []; for (let i = 0; ; i++) r.push('abc'.replace(/(?<n>b)/g, (m) => m + i).split(''), JSON.parse('[1,{\"a\":[]}]'));",
        "const l = []; for (let i = 0; i < 900; i++) l.push(fetch('https://a.com/' + i, { method: 'POST', body: 'x'.repeat(i * 100) }).then((r) => r.text())); await Promise.all(l); throw new Error('entró');",
        "const f = (n) => [n].map(() => f(n + 1)); f(0);",
        "[3, 2, 1].sort(function again() { return [2, 1].sort(again); });",
        "eval('('.repeat(20_000) + '1' + ')'.repeat(20_000)); throw new Error('entró');",
    ];
    let runs = (100..6_000)
        .step_by(590)
        .flat_map(|kb| programs.map(|program| (kb, program)));
    let runs = runs.map(|(kb, program)| async move {
        let limits = Limits {
            memory: kb << 10,
            ..FAST
        };
        let engine = Engine::new(Arc::new(Mirror::default()), Arc::default(), limits);
        let source = format!("{program}\nexport default {{}};");
        assert!(engine.load(&source).await.is_err(), "{kb} {program}");
    });
    join_all(runs).await;
}
