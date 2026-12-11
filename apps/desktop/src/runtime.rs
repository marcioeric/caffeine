//! Runtime Tokio separado para a rede: o GPUI tem seu próprio executor,
//! e o reqwest precisa de Tokio. As respostas voltam por canais oneshot.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Runtime;
use tokio::sync::oneshot;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn init() {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("caffeine-net")
            .build()
            .expect("não foi possível iniciar o runtime de rede")
    });
}

/// Roda `fut` no runtime de rede e devolve um receptor que funciona em
/// qualquer executor (inclusive o do GPUI).
#[allow(dead_code)]
pub fn spawn<F, T>(fut: F) -> oneshot::Receiver<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    RUNTIME
        .get()
        .expect("runtime::init não foi chamado")
        .spawn(async move {
            let _ = tx.send(fut.await);
        });
    rx
}

/// Como [`spawn`], devolvendo também um controle para cancelar a tarefa.
pub fn spawn_abortable<F, T>(fut: F) -> (oneshot::Receiver<T>, tokio::task::AbortHandle)
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    let handle = RUNTIME
        .get()
        .expect("runtime::init não foi chamado")
        .spawn(async move {
            let _ = tx.send(fut.await);
        });
    (rx, handle.abort_handle())
}
