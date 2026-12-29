//! All of the Hub's integration tests, in one binary: each file used to be its own, and each of those
//! compiled and linked the Hub, the daemon and their generics again.

mod real;

mod agents_tests;
mod apps_tests;
mod artifacts_tests;
mod auth_multi_user_tests;
mod browser_tests;
mod check_tests;
mod cleanup_tests;
mod codegraph_tests;
mod commands_tests;
mod core_tests;
mod dashboard_node_tests;
mod dashboard_tests;
mod dashboard_view_tests;
mod desktop_capabilities_tests;
mod editing_tests;
mod env_tests;
mod history_tests;
mod integration_tests;
mod join_tests;
mod lsp_tests;
mod mcp_server_tests;
mod netns_tests;
mod observe_tests;
mod sandbox_tests;
mod steer_tests;
mod switch_tests;
mod sync_tests;
mod terminals_tests;
mod unfinished_tests;
mod usage_tests;
mod voice_tests;
