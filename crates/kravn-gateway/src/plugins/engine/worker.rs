//! El trabajador de un plugin: recibe las llamadas, corre el motor en un hilo aparte y espera por él los
//! pedidos y los tiempos.
//!
//! Hay un solo motor por plugin, como en el TS: lo que guarda entre llamadas (un token, un contador) lo ven
//! todas. Las llamadas se intercalan cuando esperan algo. Si una se pasa del tiempo sin soltar el motor, se lo
//! tira y se arranca otro: ella falla, y las que estaban esperando no tienen la culpa.

use super::vm::{Arrived, Limits, Outcome, Stopped, Task, Vm, Wait};
use crate::logstore::LogStore;
use crate::plugins::api::{Host, Request};
use anyhow::{anyhow, bail, Context as _, Result};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinSet};

/// Lo que hace falta para arrancar el motor de un plugin, las veces que sea.
pub struct Maker {
    pub source: Arc<str>,
    pub host: Arc<dyn Host>,
    pub logs: Arc<LogStore>,
    pub limits: Limits,
}

pub struct Job {
    pub kind: &'static str,
    pub input: String,
    /// Se puede hacer de nuevo sin consecuencias: un gancho solo mira un contenido.
    pub again: bool,
    pub reply: oneshot::Sender<Result<Outcome>>,
}

enum Event {
    /// Llegó algo que esperaba esta llamada.
    Arrived(u64, u32, Arrived),
    /// A esta llamada se le acabó el tiempo.
    Late(u64),
}

/// Un motor y lo que espera.
pub struct Live {
    /// Falta solo mientras corre en otro hilo.
    vm: Option<Vm>,
    events: JoinSet<Event>,
    host: Arc<dyn Host>,
    call: Duration,
}

impl Live {
    /// Con qué nombre salen sus renglones en los registros.
    pub fn name(&self, id: &str) {
        self.vm().name(id);
    }

    fn vm(&self) -> &Vm {
        self.vm.as_ref().expect("está mientras no corre")
    }

    /// Corre un paso a nombre de una llamada. Aunque se pase del tiempo, lo que ya contestó vale.
    async fn step(&mut self, owner: u64, task: Task) -> (Vec<(u64, Outcome)>, Result<(), Stopped>) {
        let mut vm = self.vm.take().expect("está mientras no corre");
        let ran = tokio::task::spawn_blocking(move || {
            let result = vm.run(task);
            (vm, result)
        });
        let Ok((vm, result)) = ran.await else {
            return (Vec::new(), Err(Stopped));
        };
        for (token, wait) in vm.waits() {
            let (host, limit) = (self.host.clone(), self.call);
            self.events.spawn(async move {
                Event::Arrived(owner, token, perform(&*host, wait, limit).await)
            });
        }
        let outcomes = vm.outcomes();
        self.vm = Some(vm);
        (outcomes, result)
    }

    async fn next(&mut self) -> Option<Event> {
        loop {
            // Lo que se canceló también llega, sin nada.
            if let Ok(event) = self.events.join_next().await? {
                return Some(event);
            }
        }
    }
}

async fn perform(host: &dyn Host, wait: Wait, limit: Duration) -> Arrived {
    match wait {
        Wait::Sleep(time) => {
            tokio::time::sleep(time).await;
            Ok((String::new(), Vec::new()))
        }
        Wait::Fetch(request) => {
            let request = Request {
                timeout: limit,
                ..request
            };
            let reply = host.send(request).await.map_err(|e| format!("{e:#}"))?;
            let headers = reply.headers.iter();
            let headers = headers.map(|(k, v)| (k.as_str(), String::from_utf8_lossy(v.as_bytes())));
            let headers: Vec<_> = headers.collect();
            let meta = json!({ "status": reply.status, "headers": headers }).to_string();
            Ok((meta, reply.body))
        }
    }
}

const STOPPED: &str = "the plugin took too long and was stopped";
const STUCK: &str = "the plugin never answered: it waits for something that will not happen";
const RESTARTED: &str = "the plugin was restarted while this call was running";

impl Maker {
    /// Arranca el motor y carga el plugin. Devuelve lo que contó de sí mismo.
    pub async fn open(&self) -> Result<(Live, String)> {
        let (limits, host, logs) = (self.limits, self.host.clone(), self.logs.clone());
        let vm = tokio::task::spawn_blocking(move || Vm::new(limits, host, logs));
        let mut live = Live {
            vm: Some(vm.await.context("the engine stopped")??),
            events: JoinSet::new(),
            host: self.host.clone(),
            call: self.limits.call,
        };
        let load = async {
            let mut task = Task::Load(self.source.clone());
            loop {
                let (outcomes, ran) = live.step(0, task).await;
                match outcomes.into_iter().next() {
                    _ if ran.is_err() => bail!(STOPPED),
                    Some((_, Outcome::Done(facts))) => return Ok(facts),
                    Some((_, Outcome::Failed(e) | Outcome::Limit(e) | Outcome::Denied(e))) => {
                        bail!(e)
                    }
                    None if !live.vm().is_waiting() => bail!(STUCK),
                    None => {}
                }
                task = match live.next().await {
                    Some(Event::Arrived(_, token, arrived)) => Task::Event(token, arrived),
                    _ => bail!(STUCK),
                };
            }
        };
        let facts = tokio::time::timeout(self.limits.call, load).await;
        let facts = facts.map_err(|_| anyhow!(STOPPED))??;
        Ok((live, facts))
    }

    /// Atiende las llamadas hasta que nadie más pueda hacerlas.
    pub async fn serve(self, id: String, first: Live, mut jobs: mpsc::Receiver<Job>) {
        let mut worker = Worker {
            maker: self,
            id,
            live: Some(first),
            running: HashMap::new(),
            again: VecDeque::new(),
            last: 0,
        };
        loop {
            if let Some(job) = worker.again.pop_front() {
                worker.start(job).await;
                continue;
            }
            // Sin motor no hay nada que esperar.
            let next = async {
                match &mut worker.live {
                    Some(live) if !live.events.is_empty() => live.next().await,
                    _ => std::future::pending().await,
                }
            };
            tokio::select! {
                job = jobs.recv() => match job {
                    Some(job) => worker.start(job).await,
                    None => break,
                },
                event = next => match event {
                    Some(Event::Arrived(owner, token, arrived)) => {
                        worker.step(owner, Task::Event(token, arrived)).await;
                    }
                    Some(Event::Late(id)) => {
                        let limit = worker.maker.limits.call.as_secs_f64();
                        let text = format!("the plugin did not answer in {limit} seconds");
                        worker.answer(id, Err(anyhow!(text)));
                    }
                    None => {}
                },
            }
        }
    }
}

struct Running {
    job: Job,
    /// El reloj que le corta el tiempo.
    clock: AbortHandle,
}

struct Worker {
    maker: Maker,
    id: String,
    live: Option<Live>,
    running: HashMap<u64, Running>,
    /// Las que hay que hacer de nuevo.
    again: VecDeque<Job>,
    last: u64,
}

impl Worker {
    async fn start(&mut self, job: Job) {
        if job.reply.is_closed() {
            return;
        }
        if self.live.is_none() {
            match self.maker.open().await {
                Ok((live, _)) => {
                    live.name(&self.id);
                    self.live = Some(live);
                }
                Err(error) => {
                    let _ = job.reply.send(Err(error));
                    return;
                }
            }
        }
        let live = self.live.as_mut().expect("recién creado");
        self.last += 1;
        let (id, limit) = (self.last, self.maker.limits.call);
        let clock = live.events.spawn(async move {
            tokio::time::sleep(limit).await;
            Event::Late(id)
        });
        let task = Task::Call(job.kind, id, job.input.clone());
        self.running.insert(id, Running { job, clock });
        self.step(id, task).await;
    }

    fn answer(&mut self, id: u64, outcome: Result<Outcome>) {
        // Solo cuenta la primera respuesta.
        if let Some(running) = self.running.remove(&id) {
            running.clock.abort();
            let _ = running.job.reply.send(outcome);
        }
    }

    async fn step(&mut self, owner: u64, task: Task) {
        let Some(live) = &mut self.live else { return };
        let (outcomes, ran) = live.step(owner, task).await;
        let mut full = false;
        for (id, outcome) in outcomes {
            let outcome = match outcome {
                // Si se lo cortó, la falla es esa y no lo que haya dicho el plugin.
                Outcome::Failed(_) | Outcome::Limit(_) if ran.is_err() => continue,
                Outcome::Limit(error) => {
                    full |= error.contains("out of memory");
                    Err(anyhow!(error))
                }
                outcome => Ok(outcome),
            };
            self.answer(id, outcome);
        }
        if ran.is_err() {
            self.answer(owner, Err(anyhow!(STOPPED)));
            return self.restart();
        }
        let vm = self.live.as_ref().expect("sigue andando").vm();
        let stuck = !vm.is_waiting() && !self.running.is_empty();
        if full || (stuck && vm.is_full()) {
            // Lo que guarda no deja lugar: tampoco podría contestar las que siguen.
            self.answer(owner, Err(anyhow!("the plugin ran out of memory")));
            return self.restart();
        }
        if stuck {
            for id in self.running.keys().copied().collect::<Vec<_>>() {
                self.answer(id, Err(anyhow!(STUCK)));
            }
        }
    }

    /// Tira el motor. Las llamadas que quedaban se hacen de nuevo, una sola vez, si se puede.
    fn restart(&mut self) {
        tracing::warn!(
            plugin = self.id,
            "the plugin went over its limits and was restarted"
        );
        self.live = None;
        for (_, Running { mut job, .. }) in self.running.drain() {
            if job.again {
                job.again = false;
                self.again.push_back(job);
            } else {
                let _ = job.reply.send(Err(anyhow!(RESTARTED)));
            }
        }
    }
}
