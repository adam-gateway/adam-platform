//! A fake API server: a `tower` service behind a real `kube::Client`, so the provider's requests are the real ones and what it
//! does with the answers is the real code. It gives every object a uid and a version, and holds to the three rules the
//! provider leans on: a name is taken once, a patch that names an old version is a conflict, and so is a delete that names
//! another uid. It is not an API server: no validation, no controller, no garbage collection.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

use http::{Request, Response};
use kube::Client;
use kube::client::Body;
use serde_json::{Value, json};
use tower::service_fn;

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Value>,
    calls: Vec<Call>,
    fail_with: Option<u16>,
    made: u64,
}

/// One request.
#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: Option<Value>,
}

/// The fake server. Clones share one state.
#[derive(Clone)]
pub struct Fake {
    /// A `watch` channel used as a cell (AD-081: no `std::sync` lock).
    state: Arc<tokio::sync::watch::Sender<State>>,
}

pub fn path(plural: &str, ns: &str, name: &str) -> String {
    let group = match plural {
        "networkpolicies" => "/apis/networking.k8s.io/v1",
        "deployments" => "/apis/apps/v1",
        _ => "/api/v1",
    };
    format!("{group}/namespaces/{ns}/{plural}/{name}")
}

impl Fake {
    pub fn new() -> Self {
        Self {
            state: Arc::new(tokio::sync::watch::Sender::new(State::default())),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut out = None;
        self.state.send_modify(|s| out = Some(f(s)));
        out.expect("send_modify runs its closure")
    }

    pub fn client(&self) -> Client {
        let fake = self.clone();
        let service = service_fn(move |req: Request<Body>| {
            let fake = fake.clone();
            async move { Ok::<_, Infallible>(fake.handle(req).await) }
        });
        Client::new(service, "default")
    }

    /// Puts an object there, as if somebody else had.
    pub fn put(&self, plural: &str, ns: &str, name: &str, mut object: Value) {
        object["metadata"]["name"] = json!(name);
        object["metadata"]["namespace"] = json!(ns);
        self.with(|s| s.store(path(plural, ns, name), object));
    }

    pub fn get(&self, plural: &str, ns: &str, name: &str) -> Option<Value> {
        self.with(|s| s.objects.get(&path(plural, ns, name)).cloned())
    }

    /// Changes an object, which gives it a new version.
    pub fn edit(&self, plural: &str, ns: &str, name: &str, f: impl FnOnce(&mut Value)) {
        let path = path(plural, ns, name);
        self.with(|s| {
            let mut object = s.objects.get(&path).cloned().expect("the object is there");
            f(&mut object);
            s.store(path, object);
        });
    }

    pub fn fail_with(&self, code: Option<u16>) {
        self.with(|s| s.fail_with = code);
    }

    pub fn calls(&self) -> Vec<Call> {
        self.with(|s| s.calls.clone())
    }

    async fn handle(&self, req: Request<Body>) -> Response<Body> {
        let (parts, body) = req.into_parts();
        let bytes = body.collect_bytes().await.unwrap_or_default();
        let call = Call {
            method: parts.method.as_str().to_owned(),
            path: parts.uri.path().to_owned(),
            query: parts.uri.query().unwrap_or_default().to_owned(),
            body: serde_json::from_slice(&bytes).ok(),
        };
        let (code, answer) = self.with(|s| {
            s.calls.push(call.clone());
            match s.fail_with {
                Some(code) => refusal(code, "the fake is failing on purpose"),
                None => s.answer(call),
            }
        });
        Response::builder()
            .status(code)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&answer).unwrap()))
            .unwrap()
    }
}

impl State {
    /// Stores an object with a uid and a new version, and gives it back.
    fn store(&mut self, path: String, mut object: Value) -> Value {
        self.made += 1;
        if object["metadata"]["uid"].is_null() {
            object["metadata"]["uid"] = json!(format!("uid-{}", self.made));
            object["metadata"]["creationTimestamp"] = json!("2027-01-01T00:00:00Z");
        }
        object["metadata"]["resourceVersion"] = json!(self.made.to_string());
        self.objects.insert(path, object.clone());
        object
    }

    fn answer(&mut self, call: Call) -> (u16, Value) {
        let named = call.path.split('/').count() == call.path.find("/apis/").map_or(7, |_| 8);
        let body = call.body.unwrap_or_default();
        let held = self.objects.get(&call.path).cloned();
        match (call.method.as_str(), named, held) {
            ("GET", false, _) => {
                let prefix = format!("{}/", call.path);
                let items: Vec<&Value> = self
                    .objects
                    .iter()
                    .filter(|(p, _)| p.starts_with(&prefix))
                    .map(|(_, o)| o)
                    .filter(|o| selected(o, &call.query))
                    .collect();
                (
                    200,
                    json!({"apiVersion": "v1", "kind": "List", "metadata": {}, "items": items}),
                )
            }
            ("POST", false, _) => {
                let path = format!(
                    "{}/{}",
                    call.path,
                    body["metadata"]["name"].as_str().unwrap()
                );
                if self.objects.contains_key(&path) {
                    return refusal(409, "already exists");
                }
                (201, self.store(path, body))
            }
            ("PATCH", true, held) if call.query.contains("force=true") => {
                let mut object = body;
                // The status is not the caller's, and the generation counts the changes of the spec.
                let generation = match held {
                    Some(held) => {
                        object["metadata"]["uid"] = held["metadata"]["uid"].clone();
                        object["status"] = held["status"].clone();
                        let before = held["metadata"]["generation"].as_i64().unwrap_or(0);
                        before + i64::from(object["spec"] != held["spec"])
                    }
                    None => 1,
                };
                object["metadata"]["generation"] = json!(generation);
                (200, self.store(call.path, object))
            }
            (_, true, None) => refusal(404, "not found"),
            ("GET", true, Some(held)) => (200, held),
            ("PATCH", true, Some(mut held)) => {
                for key in ["uid", "resourceVersion"] {
                    let wanted = &body["metadata"][key];
                    if !wanted.is_null() && *wanted != held["metadata"][key] {
                        return refusal(409, "the object has been modified");
                    }
                }
                merge(&mut held, &body);
                (200, self.store(call.path, held))
            }
            ("DELETE", true, Some(held)) => {
                let wanted = &body["preconditions"]["uid"];
                if !wanted.is_null() && *wanted != held["metadata"]["uid"] {
                    return refusal(409, "the UID in the precondition is another");
                }
                self.objects.remove(&call.path);
                (200, held)
            }
            _ => refusal(405, "not supported by the fake"),
        }
    }
}

/// `labelSelector=a%3Db%2Cc%3Dd`, each an equality.
fn selected(object: &Value, query: &str) -> bool {
    let Some(raw) = query
        .split('&')
        .find_map(|q| q.strip_prefix("labelSelector="))
    else {
        return true;
    };
    let text = raw
        .replace("%3D", "=")
        .replace("%2C", ",")
        .replace("%2F", "/");
    text.split(',').all(|pair| {
        let (key, value) = pair.split_once('=').expect("an equality");
        object["metadata"]["labels"][key] == value
    })
}

/// RFC 7386.
fn merge(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = json!({});
    }
    let target = target.as_object_mut().expect("just made one");
    for (key, value) in patch {
        if value.is_null() {
            target.remove(key);
        } else {
            merge(target.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}

fn refusal(code: u16, message: &str) -> (u16, Value) {
    let reason = match code {
        404 => "NotFound",
        409 => "Conflict",
        _ => "Fake",
    };
    (
        code,
        json!({"apiVersion": "v1", "kind": "Status", "metadata": {}, "status": "Failure",
               "message": message, "reason": reason, "code": code}),
    )
}
