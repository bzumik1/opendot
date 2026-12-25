use opendot_flasher::core::plan::Plan;
use std::sync::LazyLock;

pub mod blocks;
pub mod device;
pub mod files;
pub mod frames;
pub mod images;
pub mod links;
pub mod messages;
pub mod server;
pub mod texts;

static PLAN: LazyLock<Plan> = LazyLock::new(Plan::shipped);

fn plan() -> &'static Plan {
    &PLAN
}
