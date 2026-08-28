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
        // the contract, not an optimisation to trade away. Serialising costs
        // little here: every handler hands its real work to the blocking pool
        // and returns quickly, and the one genuinely long job — the workspace
        // scan — is a detached `tokio::spawn` that never occupies this slot.
        .concurrency_level(1)
        .serve(service)
        .await;
}
