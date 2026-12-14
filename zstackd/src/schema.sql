PRAGMA journal_mode=WAL;
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS projects(slug TEXT PRIMARY KEY,policy TEXT,repo TEXT);
CREATE TABLE IF NOT EXISTS tasks(
 task_id TEXT PRIMARY KEY, title TEXT,project_slug TEXT,phase TEXT,next_step TEXT,
 prs TEXT,archived INTEGER,updated TEXT,state TEXT,stamp TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS tasks_fts USING fts5(task_id,title,project_slug,phase,next_step,prs);
CREATE TRIGGER IF NOT EXISTS add_fts AFTER INSERT ON tasks BEGIN
 INSERT INTO tasks_fts VALUES(new.task_id,new.title,new.project_slug,new.phase,new.next_step,new.prs);
END;
CREATE TRIGGER IF NOT EXISTS del_fts AFTER DELETE ON tasks BEGIN
 DELETE FROM tasks_fts WHERE task_id=old.task_id;
END;
CREATE TABLE IF NOT EXISTS task_events(task_id TEXT REFERENCES tasks ON DELETE CASCADE, data TEXT);
CREATE INDEX IF NOT EXISTS events_by_task ON task_events(task_id);
CREATE TABLE IF NOT EXISTS task_receipts(task_id TEXT REFERENCES tasks ON DELETE CASCADE,path TEXT PRIMARY KEY,data TEXT,modified TEXT);
CREATE INDEX IF NOT EXISTS receipts_by_task ON task_receipts(task_id);
CREATE TABLE IF NOT EXISTS inbox_actions(id TEXT PRIMARY KEY, data TEXT);
CREATE TABLE IF NOT EXISTS github_pr_cache(url TEXT PRIMARY KEY,data TEXT);
CREATE TABLE IF NOT EXISTS task_sources(path TEXT PRIMARY KEY, task_id TEXT REFERENCES tasks ON DELETE CASCADE, fingerprint TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS pr_snapshots(url TEXT PRIMARY KEY COLLATE NOCASE, data TEXT NOT NULL, fetched_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS inbox_by_delivery ON inbox_actions(json_extract(data,'$.delivery'));
CREATE INDEX IF NOT EXISTS inbox_by_event_key ON inbox_actions(json_extract(data,'$.event_key'));
