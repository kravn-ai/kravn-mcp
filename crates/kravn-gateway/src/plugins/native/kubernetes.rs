//! Cualquier cluster de Kubernetes, por su API. Espejo de `plugins/kubernetes.ts`.
//!
//! Sin dirección configurada usa el cluster donde corre Kravn, con la cuenta de servicio del pod. Esa ficha
//! puede mucho más que un usuario cualquiera: se lee de una ruta fija y solo sale hacia la dirección que
//! Kubernetes le da al pod, nunca hacia una de la configuración ni siguiendo una redirección.

use crate::outbound::Tls;
use crate::plugins::api::{self, form, Host, Reply, Request};
use crate::plugins::cache::{Cache, Key};
use crate::plugins::js::{arg, arg_or, clip, first, flag, list, number, pretty, shown};
use crate::plugins::js::{stringify, text, text_or, truthy, whole};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD_NO_PAD};
use regex::Regex;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use time::Duration;

const ACCOUNT_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";
const REDACTED: &str = "«redacted — use k8s_get_secret»";
const JSON: &str = "application/json";
const MERGE: &str = "application/merge-patch+json";
const STRATEGIC: &str = "application/strategic-merge-patch+json";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("kubernetes.json")));

pub struct Kubernetes {
    host: Arc<dyn Host>,
    pod: Option<Pod>,
    /// Los tipos que tiene cada cluster, por versión de su API.
    kinds: Cache<Arc<Vec<Value>>>,
}

/// El cluster donde corre Kravn. Sus datos los pone Kubernetes, no la configuración.
struct Pod {
    server: String,
    account: PathBuf,
}

struct Cluster {
    server: String,
    token: String,
    ca: Option<String>,
    namespace: String,
}

/// Un tipo de recurso, ubicado en la API.
struct Kind {
    base: String,
    resource: String,
    namespaced: bool,
}

#[async_trait]
impl Server for Kubernetes {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Pod {
    fn new(env: impl Fn(&str) -> Option<String>, account: PathBuf) -> Option<Self> {
        let get = |name| env(name).filter(|value| !value.is_empty());
        let host = get("KUBERNETES_SERVICE_HOST")?;
        let port = get("KUBERNETES_SERVICE_PORT_HTTPS").or_else(|| get("KUBERNETES_SERVICE_PORT"));
        let port = port.unwrap_or_else(|| "443".into());
        let server = if host.contains(':') {
            format!("https://[{host}]:{port}")
        } else {
            format!("https://{host}:{port}")
        };
        Some(Self { server, account })
    }

    /// Se lee en cada llamada: Kubernetes la renueva cada hora.
    async fn read(&self, file: &'static str) -> String {
        let text = tokio::fs::read_to_string(self.account.join(file)).await;
        text.unwrap_or_default()
    }
}

impl Kind {
    fn path(&self, namespace: &str) -> Result<String> {
        let Self { base, resource, .. } = self;
        if !self.namespaced || namespace.is_empty() {
            return Ok(format!("{base}/{resource}"));
        }
        let namespace = segment(namespace)?;
        Ok(format!("{base}/namespaces/{namespace}/{resource}"))
    }

    fn named(&self, namespace: &str, name: &str) -> Result<String> {
        Ok(format!("{}/{}", self.path(namespace)?, segment(name)?))
    }
}

impl Cluster {
    fn namespace(&self, args: &Args) -> String {
        let asked = arg(args, "namespace");
        if asked.is_empty() {
            self.namespace.clone()
        } else {
            asked
        }
    }

    fn request(&self, method: &'static str, path: &str) -> Request {
        let mut request = Request::new(method, format!("{}{path}", self.server))
            .header("authorization", format!("Bearer {}", self.token))
            .timeout(30);
        request.tls = Tls {
            ca: self.ca.clone(),
            ..Tls::default()
        };
        request
    }
}

impl Kubernetes {
    pub fn new(host: Arc<dyn Host>) -> Self {
        let pod = Pod::new(|name| std::env::var(name).ok(), ACCOUNT_DIR.into());
        Self::with(host, pod)
    }

    fn with(host: Arc<dyn Host>, pod: Option<Pod>) -> Self {
        Self {
            host,
            pod,
            kinds: Cache::default(),
        }
    }

    async fn cluster(&self, config: &Config) -> Result<Cluster> {
        let get = |name| arg(config, name);
        let mut server = get("apiServer").trim_end_matches('/').to_owned();
        let (mut token, mut ca) = (get("token"), get("caCert"));
        if server.is_empty() {
            let Some(pod) = &self.pod else {
                bail!(
                    "Kubernetes is not configured: set the API server URL + a ServiceAccount token (+ cluster CA), \
                     or run Kravn in-cluster so the pod ServiceAccount can be used."
                );
            };
            server = pod.server.clone();
            if token.is_empty() {
                token = pod.read("token").await.trim().to_owned();
            }
            if ca.is_empty() {
                ca = pod.read("ca.crt").await;
            }
        }
        if !server.starts_with("https://") {
            bail!("Kubernetes API server URL must be https.");
        }
        if token.is_empty() {
            bail!(
                "No Kubernetes token: set a ServiceAccount token, or run in-cluster with a mounted ServiceAccount."
            );
        }
        Ok(Cluster {
            server,
            token,
            ca: Some(ca).filter(|ca| !ca.is_empty()),
            namespace: first([&json!(get("namespace")), &json!("default")]),
        })
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let cluster = self.cluster(config).await?;
        match tool {
            "k8s_api_resources" => self.api_resources(&cluster, args).await,
            "k8s_list" => self.list(&cluster, args).await,
            "k8s_get" => self.get(&cluster, args).await,
            "k8s_get_secret" => self.secret(&cluster, args).await,
            "k8s_apply" => self.apply(&cluster, args).await,
            "k8s_delete" => self.delete(&cluster, args).await,
            "k8s_patch" => self.patch(&cluster, args).await,
            "k8s_scale" => self.scale(&cluster, args).await,
            "k8s_rollout_restart" => self.restart(&cluster, args).await,
            "k8s_logs" => self.logs(&cluster, args).await,
            "k8s_events" => self.events(&cluster, args).await,
            "k8s_top_pods" => self.top(&cluster, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn read(&self, cluster: &Cluster, path: &str) -> Result<Value> {
        self.send(cluster.request("GET", path)).await
    }

    async fn change(
        &self,
        cluster: &Cluster,
        path: &str,
        kind: &str,
        body: &Value,
    ) -> Result<Value> {
        let request = cluster.request("PATCH", path);
        self.send(request.header("content-type", kind).body(stringify(body)))
            .await
    }

    async fn send(&self, request: Request) -> Result<Value> {
        let reply = self.host.send(request.header("accept", JSON)).await?;
        let data = reply.json_or_message();
        let message = text(&data["message"]);
        if matches!(reply.status, 401 | 403) {
            bail!(
                "Kubernetes rejected the request ({}). The token's RBAC does not allow this — grant the \
                 ServiceAccount permission for this verb/resource. ({})",
                reply.status,
                clip(&message, 200)
            );
        }
        if !reply.ok() {
            if message.is_empty() {
                bail!("Kubernetes HTTP {}", reply.status);
            }
            bail!("{}", clip(&message, 600));
        }
        Ok(data)
    }

    /// Los tipos que hay en una versión de la API.
    async fn kinds(&self, cluster: &Cluster, version: &str) -> Result<Arc<Vec<Value>>> {
        let ca = cluster.ca.as_deref().unwrap_or_default();
        let key = Key::new(&[&cluster.server, &cluster.token, ca, version]);
        let now = self.host.now();
        if let Some(kinds) = self.kinds.get(key, now) {
            return Ok(kinds);
        }
        let data = self.read(cluster, &api_base(version)?).await?;
        let kinds = Arc::new(list(&data["resources"]).to_vec());
        // Un tipo recién instalado en el cluster se ve a los pocos minutos.
        self.kinds
            .put(key, kinds.clone(), now + Duration::minutes(5));
        Ok(kinds)
    }

    async fn kind(&self, cluster: &Cluster, version: &str, kind: &str) -> Result<Kind> {
        let kinds = self.kinds(cluster, version).await?;
        let found = kinds.iter().find(|k| k["kind"] == kind && is_resource(k));
        let found = found.ok_or_else(|| {
            anyhow!(
                "Kind \"{kind}\" not found in apiVersion \"{version}\". Run k8s_api_resources to discover valid \
                 kinds."
            )
        })?;
        Ok(Kind {
            base: api_base(version)?,
            resource: text(&found["name"]),
            namespaced: truthy(&found["namespaced"]),
        })
    }

    async fn api_resources(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let version = first([&json!(arg(args, "apiVersion")), &json!("v1")]);
        let kinds = self.kinds(cluster, &version).await?;
        let lines: Vec<_> = kinds
            .iter()
            .filter(|k| is_resource(k))
            .map(|k| {
                let reach = if truthy(&k["namespaced"]) {
                    "namespaced"
                } else {
                    "cluster"
                };
                let (kind, name) = (shown(k.get("kind")), text(&k["name"]));
                format!("• {kind}  ({version}, {reach})  → {name}")
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text(format!(
                "No resources for apiVersion \"{version}\"."
            )));
        }
        Ok(ToolResult::text(format!(
            "Resources in {version}:\n\n{}",
            lines.join("\n")
        )))
    }

    async fn list(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let (version, kind) = (arg(args, "apiVersion"), arg(args, "kind"));
        if version.is_empty() || kind.is_empty() {
            return Ok(ToolResult::error(
                "Error: apiVersion and kind are required.",
            ));
        }
        let found = self.kind(cluster, &version, &kind).await?;
        let namespace = if flag(args, "allNamespaces") {
            String::new()
        } else {
            cluster.namespace(args)
        };
        let mut query = Vec::new();
        if let Some(labels) = args.get("labelSelector").filter(|v| truthy(v)) {
            query.push(("labelSelector", text(labels)));
        }
        query.push(("limit", count(args, "limit", 100, 500).to_string()));
        let path = format!("{}?{}", found.path(&namespace)?, form(&query));
        let data = self.read(cluster, &path).await?;
        let items = list(&data["items"]);
        let place = |other: &str| {
            if namespace.is_empty() {
                other.to_owned()
            } else {
                format!(" in {namespace}")
            }
        };
        if items.is_empty() {
            return Ok(ToolResult::text(format!("No {kind} found{}.", place(""))));
        }
        let lines: Vec<_> = items.iter().map(|item| summary(item, &kind)).collect();
        Ok(ToolResult::text(format!(
            "{} {kind}{}:\n\n{}",
            items.len(),
            place(" (all namespaces)"),
            lines.join("\n")
        )))
    }

    /// Dónde está el recurso que nombran `apiVersion`, `kind` y `name`. `None` si falta alguno.
    async fn target(&self, cluster: &Cluster, args: &Args) -> Result<Option<Target>> {
        let (version, kind, name) = (
            arg(args, "apiVersion"),
            arg(args, "kind"),
            arg(args, "name"),
        );
        if version.is_empty() || kind.is_empty() || name.is_empty() {
            return Ok(None);
        }
        let found = self.kind(cluster, &version, &kind).await?;
        let namespace = cluster.namespace(args);
        let path = found.named(&namespace, &name)?;
        let label = format!("{kind}/{name}");
        let place = if found.namespaced {
            format!(" in {namespace}")
        } else {
            String::new()
        };
        Ok(Some(Target { path, label, place }))
    }

    async fn get(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let Some(target) = self.target(cluster, args).await? else {
            return Ok(ToolResult::error(
                "Error: apiVersion, kind and name are required.",
            ));
        };
        let object = redact(self.read(cluster, &target.path).await?);
        Ok(ToolResult::text(format!(
            "```json\n{}\n```",
            clip(&pretty(&object), 20_000)
        )))
    }

    async fn secret(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let name = arg(args, "name");
        if name.is_empty() {
            return Ok(ToolResult::error("Error: name is required."));
        }
        let secrets = Kind {
            base: "/api/v1".into(),
            resource: "secrets".into(),
            namespaced: true,
        };
        let path = secrets.named(&cluster.namespace(args), &name)?;
        let found = self.read(cluster, &path).await?;
        let values = found["data"].as_object().into_iter().flatten();
        let lines: Vec<_> = values
            .map(|(key, value)| {
                let value = text(value);
                let bytes = BASE64_STANDARD_NO_PAD.decode(value.trim_end_matches('='));
                let value = bytes.map_or("(binary)".into(), |b| {
                    String::from_utf8_lossy(&b).into_owned()
                });
                format!("{key}: {value}")
            })
            .collect();
        let lines = if lines.is_empty() {
            "(no data)".into()
        } else {
            lines.join("\n")
        };
        Ok(ToolResult::text(format!(
            "Secret {}/{name} (type {}):\n\n{lines}",
            shown(found["metadata"].get("namespace")),
            text_or(&found["type"], "Opaque")
        )))
    }

    async fn apply(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let manifest = match args.get("manifest") {
            Some(Value::String(text)) => serde_json::from_str(text)
                .map_err(|_| anyhow!("manifest must be a JSON object (or JSON string)."))?,
            given => given.cloned().unwrap_or_default(),
        };
        let field = |value: &Value| text(value).trim().to_owned();
        let meta = &manifest["metadata"];
        let (version, kind) = (field(&manifest["apiVersion"]), field(&manifest["kind"]));
        let name = field(&meta["name"]);
        if version.is_empty() || kind.is_empty() || name.is_empty() {
            return Ok(ToolResult::error(
                "Error: manifest needs apiVersion, kind and metadata.name.",
            ));
        }
        let found = self.kind(cluster, &version, &kind).await?;
        let namespace = if found.namespaced {
            first([&json!(field(&meta["namespace"])), &json!(cluster.namespace)])
        } else {
            String::new()
        };
        // `force` se queda con los campos que hoy maneja otro.
        let path = found.named(&namespace, &name)? + "?fieldManager=kravn&force=true";
        let kind_of_patch = "application/apply-patch+yaml";
        let made = self
            .change(cluster, &path, kind_of_patch, &manifest)
            .await?;
        let place = if namespace.is_empty() {
            namespace
        } else {
            format!(" in {namespace}")
        };
        Ok(ToolResult::text(format!(
            "Applied {kind}/{name}{place} (resourceVersion {}).",
            text_or(&made["metadata"]["resourceVersion"], "?")
        )))
    }

    async fn delete(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let Some(target) = self.target(cluster, args).await? else {
            return Ok(ToolResult::error(
                "Error: apiVersion, kind and name are required.",
            ));
        };
        self.send(cluster.request("DELETE", &target.path)).await?;
        let Target { label, place, .. } = target;
        Ok(ToolResult::text(format!("Deleted {label}{place}.")))
    }

    async fn patch(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        const MISSING: &str = "Error: apiVersion, kind, name and patch are required.";
        let named = ["apiVersion", "kind", "name"].map(|name| !arg(args, name).is_empty());
        let Some(patch) = args.get("patch").filter(|_| named == [true; 3]) else {
            return Ok(ToolResult::error(MISSING));
        };
        let kind = match &*arg_or(args, "patchType", "merge") {
            "merge" => MERGE,
            "strategic" => STRATEGIC,
            "json" => "application/json-patch+json",
            _ => {
                return Ok(ToolResult::error(
                    "Error: patchType must be merge, strategic or json.",
                ))
            }
        };
        let Some(target) = self.target(cluster, args).await? else {
            return Ok(ToolResult::error(MISSING));
        };
        self.change(cluster, &target.path, kind, patch).await?;
        Ok(ToolResult::text(format!("Patched {}.", target.label)))
    }

    /// Lo mismo que `target`, para lo que siempre está en `apps/v1`.
    async fn workload(&self, cluster: &Cluster, args: &Args) -> Result<Option<Target>> {
        let mut args = args.clone();
        args.insert("apiVersion".into(), "apps/v1".into());
        self.target(cluster, &args).await
    }

    async fn scale(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        const MISSING: &str = "Error: kind, name and replicas are required.";
        let Some(replicas) = whole(args, "replicas").map(|n| n.max(0)) else {
            return Ok(ToolResult::error(MISSING));
        };
        let Some(target) = self.workload(cluster, args).await? else {
            return Ok(ToolResult::error(MISSING));
        };
        let body = json!({ "spec": { "replicas": replicas } });
        let path = target.path + "/scale";
        self.change(cluster, &path, MERGE, &body).await?;
        Ok(ToolResult::text(format!(
            "Scaled {} to {replicas} replica(s).",
            target.label
        )))
    }

    async fn restart(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let Some(target) = self.workload(cluster, args).await? else {
            return Ok(ToolResult::error("Error: kind and name are required."));
        };
        // Alcanza con que la marca cambie: la versión del recurso cambia con cada reinicio.
        let found = self.read(cluster, &target.path).await?;
        let now = self.host.now().unix_timestamp().to_string();
        let mark = text_or(&found["metadata"]["resourceVersion"], &now);
        let mark = json!({ "kubectl.kubernetes.io/restartedAt": format!("kravn-{mark}") });
        let body = json!({ "spec": { "template": { "metadata": { "annotations": mark } } } });
        self.change(cluster, &target.path, STRATEGIC, &body).await?;
        Ok(ToolResult::text(format!(
            "Triggered a rolling restart of {}.",
            target.label
        )))
    }

    async fn logs(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let name = arg(args, "name");
        if name.is_empty() {
            return Ok(ToolResult::error("Error: name (pod) is required."));
        }
        let mut query = vec![("tailLines", count(args, "tailLines", 200, 2000).to_string())];
        if let Some(container) = args.get("container").filter(|v| truthy(v)) {
            query.push(("container", text(container)));
        }
        if flag(args, "previous") {
            query.push(("previous", "true".into()));
        }
        let namespace = segment(&cluster.namespace(args))?;
        let path = format!(
            "/api/v1/namespaces/{namespace}/pods/{}/log?{}",
            segment(&name)?,
            form(&query)
        );
        let request = cluster.request("GET", &path).header("accept", "text/plain");
        let reply: Reply = self.host.send(request).await?;
        let log: String = reply.text().chars().take(200_000).collect();
        if !reply.ok() {
            return Ok(ToolResult::error(format!(
                "Could not read logs ({}): {}",
                reply.status,
                clip(&log, 300)
            )));
        }
        let log = log.trim();
        Ok(ToolResult::text(if log.is_empty() {
            "(log is empty)".into()
        } else {
            format!("```\n{log}\n```")
        }))
    }

    async fn events(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
        let namespace = cluster.namespace(args);
        let mut query = vec![("limit", count(args, "limit", 50, 200).to_string())];
        let name = args.get("name").filter(|v| truthy(v)).map(text);
        if let Some(name) = &name {
            query.push(("fieldSelector", format!("involvedObject.name={name}")));
        }
        let path = format!(
            "/api/v1/namespaces/{}/events?{}",
            segment(&namespace)?,
            form(&query)
        );
        let data = self.read(cluster, &path).await?;
        let items = list(&data["items"]);
        if items.is_empty() {
            let about = name.map_or(String::new(), |name| format!(" for {name}"));
            return Ok(ToolResult::text(format!(
                "No events in {namespace}{about}."
            )));
        }
        let lines: Vec<_> = items
            .iter()
            .map(|e| {
                let object = &e["involvedObject"];
                let object = format!("{}/{}", text(&object["kind"]), text(&object["name"]));
                let when = text_or(&e["lastTimestamp"], &text(&e["eventTime"]));
                let message = text(&e["message"]);
                format!(
                    "• [{}] {object}  {}: {}  ({when})",
                    shown(e.get("type")),
                    shown(e.get("reason")),
                    clip(&SPACE.replace_all(&message, " "), 160)
                )
            })
            .collect();
        Ok(ToolResult::text(format!(
            "Events in {namespace}:\n\n{}",
            lines.join("\n")
        )))
    }

    async fn top(&self, cluster: &Cluster, args: &Args) -> Result<ToolResult> {
        let pods = Kind {
            base: "/apis/metrics.k8s.io/v1beta1".into(),
            resource: "pods".into(),
            namespaced: !flag(args, "allNamespaces"),
        };
        let path = pods.path(&cluster.namespace(args))?;
        let data = self.read(cluster, &path).await?;
        let items = list(&data["items"]);
        if items.is_empty() {
            return Ok(ToolResult::text(
                "No pod metrics (is metrics-server installed?).",
            ));
        }
        let lines: Vec<_> = items
            .iter()
            .map(|p| {
                let used = list(&p["containers"]).iter().map(|c| &c["usage"]);
                let cpu: f64 = used.clone().map(|u| millicores(&text(&u["cpu"]))).sum();
                let memory: f64 = used.map(|u| mebibytes(&text(&u["memory"]))).sum();
                let get = |name| shown(p["metadata"].get(name));
                let (namespace, name) = (get("namespace"), get("name"));
                // El cero suma positivo: una lista vacía da `-0`.
                let (cpu, memory) = (cpu + 0.0, memory + 0.0);
                format!("• {namespace}/{name}  {cpu}m CPU  {memory}Mi")
            })
            .collect();
        Ok(ToolResult::text(format!(
            "Pod usage:\n\n{}",
            lines.join("\n")
        )))
    }
}

struct Target {
    path: String,
    /// `Pod/web`
    label: String,
    /// ` in default`, si está en un espacio.
    place: String,
}

/// `v1` es `/api/v1` y `apps/v1` es `/apis/apps/v1`. La versión la da el modelo: con otra forma, el pedido
/// podría ir a cualquier parte de la API.
fn api_base(version: &str) -> Result<String> {
    static VALID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^(?:[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?/)?[a-z](?:[a-z0-9-]*[a-z0-9])?$").unwrap()
    });
    if !VALID.is_match(version) {
        bail!("Invalid apiVersion \"{version}\" (e.g. v1, apps/v1).");
    }
    let root = if version.contains('/') { "apis" } else { "api" };
    Ok(format!("/{root}/{version}"))
}

/// El nombre de un objeto o de un espacio, como parte de la ruta. Kubernetes no acepta estos caracteres en ninguno, y
/// resuelve la ruta ya decodificada: el espacio `prod/secrets` sería la lista de sus secretos.
fn segment(name: &str) -> Result<String> {
    if name.contains(['/', '%']) {
        bail!("Invalid name \"{name}\".");
    }
    api::segment(name)
}

/// Un recurso, y no una parte de otro como `pods/log`.
fn is_resource(kind: &Value) -> bool {
    let name = kind["name"].as_str();
    name.is_some_and(|name| !name.contains('/'))
}

/// `Math.trunc(Number(args.name)) || default`, entre 1 y un máximo.
fn count(args: &Args, name: &str, default: i64, max: i64) -> i64 {
    let n = number(args.get(name)) as i64;
    (if n == 0 { default } else { n }).clamp(1, max)
}

/// Tapa los valores de un secreto, y los de cada uno si es una lista. También la copia que deja `kubectl apply` en una anotación, que los lleva
/// enteros: para verlos está `k8s_get_secret`, que se puede poner bajo aprobación.
fn redact(mut object: Value) -> Value {
    let kind = text(&object["kind"]);
    if let Some(Value::Array(items)) = object.get_mut("items") {
        for item in items {
            // En una lista de un solo tipo, sus partes no lo dicen.
            if kind == "SecretList" && item.is_object() {
                item["kind"] = "Secret".into();
            }
            *item = redact(item.take());
        }
        return object;
    }
    if kind != "Secret" {
        return object;
    }
    for field in ["data", "stringData"] {
        let values = object.get_mut(field).and_then(Value::as_object_mut);
        for (_, value) in values.into_iter().flatten() {
            *value = REDACTED.into();
        }
    }
    let annotations = object.pointer_mut("/metadata/annotations");
    let copy =
        annotations.and_then(|a| a.get_mut("kubectl.kubernetes.io/last-applied-configuration"));
    if let Some(copy) = copy {
        *copy = REDACTED.into();
    }
    object
}

fn summary(item: &Value, kind: &str) -> String {
    let (meta, status) = (&item["metadata"], &item["status"]);
    let mut namespace = text(&meta["namespace"]);
    if !namespace.is_empty() {
        namespace += "/";
    }
    let last = list(&status["conditions"]).last();
    let last = last.map_or(String::new(), |c| text(&c["type"]));
    let mut phase = text_or(&status["phase"], &last);
    if !phase.is_empty() {
        phase = format!("  [{phase}]");
    }
    let ready = status.get("readyReplicas").map_or(String::new(), |ready| {
        let wanted = text_or(&item["spec"]["replicas"], "?");
        format!(" {}/{wanted} ready", text_or(ready, "0"))
    });
    let name = shown(meta.get("name"));
    format!("• {namespace}{name}  ({kind}){phase}{ready}")
}

/// El número con el que empieza una cantidad como `250m` o `2048Ki`.
fn leading(quantity: &str) -> f64 {
    let end = quantity.find(|c: char| !c.is_ascii_digit() && c != '.');
    let digits = &quantity[..end.unwrap_or(quantity.len())];
    digits.parse().unwrap_or_default()
}

fn millicores(cpu: &str) -> f64 {
    let n = leading(cpu);
    match cpu.chars().last() {
        Some('n') => (n / 1e6).round(),
        Some('u') => (n / 1e3).round(),
        Some('m') => n,
        _ => (n * 1e3).round(),
    }
}

fn mebibytes(memory: &str) -> f64 {
    let n = leading(memory);
    if memory.ends_with("Ki") {
        (n / 1024.0).round()
    } else if memory.ends_with("Mi") {
        n
    } else if memory.ends_with("Gi") {
        n * 1024.0
    } else {
        (n / 1_048_576.0).round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::api::Redirect;
    use crate::plugins::replay::{self, ask, Canned};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/kubernetes.json");
        let disk = tempfile::tempdir().unwrap();
        replay::check_with(recorded, |host, case| {
            let account = tempfile::tempdir_in(&disk).unwrap().keep();
            for (path, content) in case["files"].as_object().into_iter().flatten() {
                let file = path.strip_prefix(ACCOUNT_DIR).unwrap().trim_matches('/');
                std::fs::write(account.join(file), content.as_str().unwrap()).unwrap();
            }
            let env = |name: &str| case["env"][name].as_str().map(str::to_owned);
            Box::new(Kubernetes::with(host, Pod::new(env, account)))
        })
        .await;
    }

    fn remote(token: &str) -> Value {
        json!({ "apiServer": "https://k8s", "token": token })
    }

    #[tokio::test]
    async fn a_name_cannot_leave_its_place_in_the_api() {
        let kinds = json!({ "resources": [{ "name": "pods", "kind": "Pod", "namespaced": true }] });
        for args in [
            json!({ "name": "..", "namespace": "prod" }),
            json!({ "name": ".", "namespace": "prod" }),
            json!({ "name": "a", "namespace": ".." }),
            json!({ "name": "prod/secrets" }),
            json!({ "name": "a%2Fb" }),
            json!({ "name": "a", "namespace": "prod/secrets" }),
            json!({ "name": "a", "namespace": "prod%2Fsecrets" }),
            json!({ "name": "a", "apiVersion": "v1/../../api/v1" }),
            json!({ "name": "a", "apiVersion": "v1?x=" }),
            json!({ "name": "a", "apiVersion": "../v1" }),
            json!({ "name": "a", "apiVersion": "a/b/v1" }),
        ] {
            let kinds = kinds.to_string();
            let host = Canned::new(move |_| (200, kinds.clone()));
            let plugin = Kubernetes::with(host.clone(), None);
            for tool in ["k8s_delete", "k8s_get", "k8s_logs", "k8s_get_secret"] {
                let mut all = json!({ "apiVersion": "v1", "kind": "Pod" });
                let given = args.as_object().unwrap().clone();
                let simple = matches!(tool, "k8s_logs" | "k8s_get_secret");
                if simple && given.contains_key("apiVersion") {
                    continue;
                }
                all.as_object_mut().unwrap().extend(given);
                let said = ask(&plugin, tool, all, &remote("x")).await;
                assert!(said.starts_with("Invalid "), "{tool} {args}: {said}");
            }
            let asked = host.urls();
            assert!(asked.iter().all(|a| a == "https://k8s/api/v1"), "{asked:?}");
        }
        assert_eq!(api_base("v1").unwrap(), "/api/v1");
        let custom = api_base("cert-manager.io/v1alpha2").unwrap();
        assert_eq!(custom, "/apis/cert-manager.io/v1alpha2");
    }

    #[test]
    fn a_secret_is_hidden_everywhere_it_appears() {
        let copy = "kubectl.kubernetes.io/last-applied-configuration";
        let seen = redact(json!({
            "kind": "Secret",
            "metadata": { "name": "s", "annotations": { copy: "{\"data\":\"c2VjcmV0bw==\"}", "a": "b" } },
            "data": { "k": "c2VjcmV0bw==" },
            "stringData": { "k": "secreto" },
        }));
        let text = seen.to_string();
        assert!(
            !text.contains("secreto") && !text.contains("c2Vj"),
            "{text}"
        );
        assert_eq!(seen["metadata"]["annotations"]["a"], "b");
        let other = json!({ "kind": "ConfigMap", "data": { "k": "v" } });
        assert_eq!(redact(other.clone()), other);

        let secret = json!({ "metadata": { "name": "s" }, "data": { "k": "c2VjcmV0bw==" } });
        let mut named = secret.clone();
        named["kind"] = "Secret".into();
        let inner = json!({ "kind": "List", "items": [named] });
        for list in [
            json!({ "kind": "SecretList", "items": [secret] }),
            json!({ "kind": "List", "items": [other, named, inner] }),
        ] {
            let seen = redact(list).to_string();
            assert!(!seen.contains("c2Vj") && seen.contains(REDACTED), "{seen}");
        }
    }

    #[tokio::test]
    async fn what_a_cluster_has_is_not_shared_between_tokens() {
        let host = Canned::new(|_| (200, "{}".into()));
        let plugin = Kubernetes::with(host.clone(), None);
        for token in ["uno", "uno", "dos"] {
            ask(&plugin, "k8s_api_resources", json!({}), &remote(token)).await;
        }
        assert_eq!(host.urls().len(), 2);
    }

    #[tokio::test]
    async fn scaling_needs_a_number() {
        let host = Canned::new(|_| (200, "{}".into()));
        let plugin = Kubernetes::with(host.clone(), None);
        for replicas in [json!(null), json!(""), json!("tres")] {
            let args = json!({ "kind": "Deployment", "name": "web", "replicas": replicas });
            let said = ask(&plugin, "k8s_scale", args, &remote("x")).await;
            assert_eq!(said, "Error: kind, name and replicas are required.");
        }
        assert!(host.urls().is_empty());
    }

    #[tokio::test]
    async fn a_long_log_is_cut() {
        let plugin = Kubernetes::with(Canned::new(|_| (200, "ñ".repeat(200_010))), None);
        let said = ask(&plugin, "k8s_logs", json!({ "name": "a" }), &remote("x")).await;
        assert_eq!(said, format!("```\n{}\n```", "ñ".repeat(200_000)));
    }

    #[test]
    fn the_cluster_of_the_pod_comes_from_its_environment() {
        let pod = |host: &str| {
            let host = host.to_owned();
            let env = move |name: &str| (name == "KUBERNETES_SERVICE_HOST").then(|| host.clone());
            Pod::new(env, PathBuf::new()).map(|pod| pod.server)
        };
        assert_eq!(pod("10.0.0.1").unwrap(), "https://10.0.0.1:443");
        assert_eq!(pod("fd00::1").unwrap(), "https://[fd00::1]:443");
        assert_eq!(pod(""), None);
    }

    #[tokio::test]
    async fn the_token_of_the_pod_only_goes_to_its_cluster() {
        let account = tempfile::tempdir().unwrap();
        std::fs::write(account.path().join("token"), "del-pod").unwrap();
        let host = Canned::new(|_| (200, "{}".into()));
        let env = |name: &str| (name == "KUBERNETES_SERVICE_HOST").then(|| "10.0.0.1".into());
        let plugin = Kubernetes::with(host.clone(), Pod::new(env, account.path().into()));
        for config in [
            json!({}),
            json!({ "apiServer": "https://otro.com" }),
            json!({ "apiServer": "https://otro.com", "token": "propia" }),
        ] {
            ask(&plugin, "k8s_events", json!({}), &config).await;
        }
        let asked = host.asked.lock().unwrap();
        let sent: Vec<_> = asked
            .iter()
            .map(|r| (r.url.split("/api").next().unwrap(), &*r.headers[0].1))
            .collect();
        assert_eq!(
            sent,
            [
                ("https://10.0.0.1:443", "Bearer del-pod"),
                ("https://otro.com", "Bearer propia"),
            ]
        );
        assert!(asked.iter().all(|r| r.redirect == Redirect::Error));
    }
}
