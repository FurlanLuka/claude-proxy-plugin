pub mod config;
pub mod git;
pub mod logging;

pub mod parse {
    pub mod languages;
    pub mod units;
}

pub mod graph {
    pub mod candidates;
    pub mod entry_points;
    pub mod imports;
    pub mod links;
    pub mod reach;
    pub mod routes;
}

pub mod map {
    pub mod assemble;
    pub mod catchup;
    pub mod coverage;
    pub mod decisions;
    pub mod evidence;
    pub mod model;
    pub mod render;
    pub mod second_look;
    pub mod store;
}

pub mod agents {
    pub mod area;
    pub mod checker;
    pub mod client;
    pub mod features;
    pub mod lead;
    pub mod llm;
    pub mod overview;
    pub mod rename;
    pub mod reconcile;
    pub mod taxonomy;
    pub mod voice;
    pub mod writer;
}

pub mod pipeline {
    pub mod boundaries;
    pub mod lock;
    pub mod run;
    pub mod cost;
    pub mod files;
    pub mod inspect;
    pub mod scan;
    pub mod workers;
    pub mod write;
}

pub mod search {
    pub mod index;
    pub mod query;
    pub mod rank;
}

pub mod serve {
    pub mod next;
    pub mod publish;
    pub mod run;
    pub mod status;
}

pub mod view {
    pub mod api;
    pub mod cache;
    pub mod mcp;
    pub mod server;
    pub mod sync;
}

pub mod eval;
#[doc(hidden)]
pub mod testing;
pub mod util;
