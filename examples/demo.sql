-- DrixDB demo: a small project tracker with users, row level security and functions.
-- Run with:  drix -f examples/demo.sql   (or paste into the Studio SQL editor)

CREATE TABLE IF NOT EXISTS teams (
  id SERIAL PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  created_at TIMESTAMP NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS members (
  id SERIAL PRIMARY KEY,
  team_id INT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  user_name TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'member' CHECK (role IN ('owner', 'member', 'viewer')),
  UNIQUE (team_id, user_name)
);

CREATE TABLE IF NOT EXISTS projects (
  id SERIAL PRIMARY KEY,
  team_id INT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  budget DECIMAL(12, 2) DEFAULT 0,
  meta JSON,
  created_at TIMESTAMP NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tasks (
  id BIGSERIAL PRIMARY KEY,
  project_id INT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'todo' CHECK (status IN ('todo', 'doing', 'done')),
  assignee TEXT,
  estimate_hours FLOAT,
  due DATE,
  created_at TIMESTAMP NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS tasks_status ON tasks (status);

INSERT INTO teams (name) VALUES ('Platform'), ('Mobile'), ('Design') ON CONFLICT (name) DO NOTHING;

INSERT INTO members (team_id, user_name, role) VALUES
  (1, 'alice', 'owner'), (1, 'bob', 'member'), (2, 'bob', 'owner'), (2, 'carla', 'member'), (3, 'carla', 'owner')
ON CONFLICT (team_id, user_name) DO NOTHING;

INSERT INTO projects (team_id, name, budget, meta) VALUES
  (1, 'Storage engine v2', 120000, '{"priority": "high", "tags": ["core", "perf"]}'),
  (1, 'Query planner', 80000, '{"priority": "high"}'),
  (2, 'iOS app', 60000, '{"priority": "medium", "tags": ["mobile"]}'),
  (2, 'Android app', 55000, '{"priority": "medium"}'),
  (3, 'Design system', 30000, '{"priority": "low"}');

INSERT INTO tasks (project_id, title, status, assignee, estimate_hours, due) VALUES
  (1, 'Write-ahead log checksums', 'done', 'alice', 6, '2026-11-02'),
  (1, 'Group commit', 'doing', 'alice', 12, '2026-12-01'),
  (1, 'B+tree node merging', 'todo', 'bob', 16, '2026-12-15'),
  (2, 'Hash join spill to disk', 'todo', 'bob', 20, '2027-01-10'),
  (2, 'Cost-based join ordering', 'doing', 'alice', 24, '2026-12-20'),
  (3, 'Offline mode', 'doing', 'carla', 10, '2026-12-05'),
  (3, 'Push notifications', 'todo', 'bob', 8, '2026-12-12'),
  (4, 'Material 3 theme', 'done', 'carla', 5, '2026-11-10'),
  (5, 'Color tokens', 'done', 'carla', 3, '2026-10-20'),
  (5, 'Data grid component', 'doing', 'carla', 14, '2026-12-02');

-- Users (passwords must be at least 8 characters)
CREATE USER IF NOT EXISTS alice WITH PASSWORD 'alice-password';
CREATE USER IF NOT EXISTS bob WITH PASSWORD 'bob-password';
CREATE USER IF NOT EXISTS carla WITH PASSWORD 'carla-password';

GRANT SELECT ON teams, members TO authenticated;
GRANT SELECT, INSERT, UPDATE, DELETE ON projects, tasks TO authenticated;

-- Helper used by the policies. SECURITY DEFINER lets it read members regardless of RLS.
-- Inside a definer function current_user is the function owner, so we use session_user
-- (the signed-in user). current_user_id() also always refers to the signed-in user.
CREATE OR REPLACE FUNCTION is_member(team INT) RETURNS BOOL STABLE SECURITY DEFINER AS $$
  SELECT EXISTS (SELECT 1 FROM members m WHERE m.team_id = team AND m.user_name = session_user)
$$;

CREATE OR REPLACE FUNCTION project_progress(project INT) RETURNS DECIMAL STABLE AS $$
  SELECT round(100.0 * sum(CASE WHEN status = 'done' THEN 1 ELSE 0 END) / nullif(count(*), 0), 1)
  FROM tasks WHERE project_id = project
$$;

ALTER TABLE projects ENABLE ROW LEVEL SECURITY;
ALTER TABLE tasks ENABLE ROW LEVEL SECURITY;

CREATE POLICY team_projects ON projects FOR ALL TO authenticated
  USING (is_member(team_id)) WITH CHECK (is_member(team_id));

CREATE POLICY team_tasks ON tasks FOR ALL TO authenticated
  USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = project_id))
  WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = project_id));

-- Try it:  SELECT p.name, project_progress(p.id) FROM projects p;
-- Then sign in as alice in the Studio and see only the Platform team's projects.
