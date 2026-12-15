#![forbid(unsafe_code)]
//! Test and benchmark executable only. This mock is never linked to the product.

#[path = "../src/economic_text.rs"]
mod economic_text;
#[path = "../src/engine.rs"]
mod engine;
#[path = "../src/launcher.rs"]
mod launcher;
#[path = "../src/ops.rs"]
mod ops;
#[path = "../src/rpc.rs"]
mod rpc;

mod access {
    /// The phase 2 harness sends increasing RPC IDs on a single stdio stream.
    #[derive(Default)]
    pub struct Access {
        last_id: Option<u64>,
    }

    impl Access {
        pub fn ready(&self) -> bool {
            true
        }

        pub fn authorize(
            &mut self,
            req: &grade_connector_ipc::JsonRpcRequest,
            session: &str,
        ) -> bool {
            if req.params["session_id"] != session || self.last_id.is_some_and(|id| req.id <= id) {
                return false;
            }
            self.last_id = Some(req.id);
            true
        }
    }
}

fn main() -> std::process::ExitCode {
    launcher::run()
}
