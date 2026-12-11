use fe_packing_lib::db::Database;
use std::path::PathBuf;

fn default_db_path() -> PathBuf {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .expect("LOCALAPPDATA environment variable not set");
    local_app_data
        .join("com.fepacking.desktop")
        .join("fe-packing.db")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: import_json <json_path> [db_path]");
        std::process::exit(2);
    }

    let json_path = PathBuf::from(&args[1]);
    let db_path = args
        .get(2)
        .map(PathBuf::from)
        .unwrap_or_else(default_db_path);

    let content = std::fs::read_to_string(&json_path).expect("failed to read JSON file");
    let db = Database::open(&db_path).expect("failed to open SQLite database");
    let summary = db
        .import_config(&content, None, "upsert")
        .expect("failed to import config");

    println!(
        "Import completed -> db: {}\nServers: added={}, updated={}, skipped={}\nProjects: added={}, updated={}, skipped={}\nEnvironments: added={}, updated={}, skipped={}",
        db_path.display(),
        summary.servers_added,
        summary.servers_updated,
        summary.servers_skipped,
        summary.projects_added,
        summary.projects_updated,
        summary.projects_skipped,
        summary.environments_added,
        summary.environments_updated,
        summary.environments_skipped
    );

    let servers = db.list_servers().expect("failed to list servers");
    println!("Total servers in DB: {}", servers.len());
    for s in servers {
        println!(
            "  - {} | {}@{}:{} | auth={} | has_secret={}",
            s.name, s.username, s.host, s.port, s.auth_type, s.has_secret
        );
    }
}
