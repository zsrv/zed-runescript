use runescript_language_server::backend::Backend;

#[tokio::main]
async fn main() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = tower_lsp::LspService::new(Backend::new);
    tower_lsp::Server::new(stdin, stdout, socket)
        // Process one message at a time.
        //
        // `tower-lsp` otherwise drives incoming messages through
        // `buffer_unordered(4)`, which starts a request's future as soon as
        // the preceding notification's future yields — and every notification
        // handler here yields, because the work is offloaded to
        // `spawn_blocking`. That makes `didOpen`/`didChange` race the very
        // requests they are supposed to be seen by: a `semanticTokens/full`
        // or `prepareRename` sent straight after a `didOpen` could reach the
        // world before `scan::open_document` had put the document in it, and
        // be answered against a world that has never heard of the file. The
        // symptom is a blank answer on a freshly opened file with no second
        // chance, since nothing invalidates it afterwards.
        //
        // Document synchronisation is only meaningful if a request is
        // answered against the edits that preceded it, so arrival order is
        // the contract, not an optimisation to trade away.
        //
        // Serialising costs nothing, including for the one genuinely long job.
        // The workspace scan is ~2.6s on a real content tree and it *is*
        // awaited in this slot — by `initialized`, and again on every
        // `.git/HEAD` branch switch. What makes that free is that the scan
        // holds the world's **write** lock for its whole duration: under any
        // concurrency level, every other handler would reach for the read lock
        // and block there for exactly as long. Serialising only moves the wait
        // from the lock to the queue.
        //
        // **The invariant this slot imposes: no handler may await a
        // server→client request.** A request's answer arrives as an incoming
        // message, and an incoming message needs this slot — which the waiting
        // handler is holding. tower-lsp's server→client channel is bounded at
        // 100, so once it is full the deadlock is permanent and unrecoverable.
        // Every such call is therefore detached into a `tokio::spawn`:
        // `initialized`'s `register_capability`, `executeCommand`'s
        // `show_document`, and the `semanticTokens/refresh` a background
        // rebuild sends. Notifications (`publishDiagnostics`, `logMessage`)
        // are safe to await — nothing comes back.
        .concurrency_level(1)
        .serve(service)
        .await;
}
