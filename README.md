# Holliday

![Holliday](./assets/HollidayGloat.png)

Wrangle your controllers



## Goal
Holliday aims to provide a way for external systems (controllers) to work on tasks in a repeatable manner.
The main goal is to define a "Task" and supply tools for controllers to finish that task.
Holliday lets multiple controllers work on the same task asynchronously. It is encouraged to use cooperation
between different models to achieve cost optimization on the task.

Everything is configurable through a configuration file. This should be how you achieve replayability
on the logic of tasks.

#### What is a controller?
A controller is any entity that can respond with actions to a situation. Practically, that means a human,
a script, or LLM's. Holliday provides the controllers working on a task with the execution environment and 
interaction framework while controllers make decisions.

##### Supported Controllers:
###### Anthropic API (Claude)
```toml
[controllers.my_anthropic_controller]
type = "claude"
model = "claude-opus-5-5"
api_key_env = "ANTHROPIC_API_KEY"
effort = "medium"
max_tokens = 32000
```

###### OpenAI API Compatible Callers
```toml
[controllers.my_openai_api_controller]
type = "openai"
model = "..."
api_key_env = "OPENAI_API_KEY"
base_url = "https://api.openai.com/v1"

# Allows sending additional fields to the api,
# because some openai compatible apis allow such
# as llamacpp
[controllers.my_openai_api_controller.request]
max_output_tokens = 32000
reasoning = { effort = "medium" }
```

#### Whats the difference between holliday and claude code or codex?
Claude code, codex, open code and similar tools provide a generic, all purpose, "out of the box" user facing experience for a developer
to run arbitrary actions without structure. While great for a wide range of tasks, they cannot be used as basis
for "agentic" systems due to the lack of reproducability and enforcing that is possible. 
In short, these tools serve a different purpose, and it is encouraged to use both.

#### DAG Functionality?
Currently, I believe DAG/structured multi step workflows should be a seperate layer, where an actual DAG engine orchestrates
multiple runs of holliday. It is advised to use an engine like Apache Airflow or Argo Workflows, and share data through steps with
any design choice that fits your need, and use the templating features these engines provide in order to reuse configuration.

## Running
Run holliday by providing it with a configuration file:

```sh
holliday run task.toml
```

The log of the run is printed to stdout as it ends. Adding `--log-file <file>` also writes it to that file for further analysis,
and `-v` (or `-vv`) shows more of what happens along the way on stderr.

Other commands:

- `holliday verify <config>` reads a config as a run would, but runs nothing.
- `holliday schema` prints the JSON schema of a config.
- `holliday explain [key path]` explains what a part of a config takes, e.g. `holliday explain tools.shell`.

Run `holliday --help` or `holliday <command> --help` for every option.

### The run log
Holliday can record a run as rows of a table, so that runs can be queried and compared in a database:

```sh
holliday run task.toml --csv run.csv
holliday run task.toml --webhook https://example.com/holliday
```

Both can be given at once, and both write the same rows as the run goes. An action has a `running` row as it starts,
and another row as it ends, which repeats the first and says how it went (a `complete` or `reject` has only the latter).
The run is itself an action, whose `action_id` is the `run_id`: once it has a row that is not `running`, the run is over.
A run that is killed or interrupted stays `running`.

The rows fit this table (MySQL):

```sql
CREATE TABLE holliday_run_log (
  run_id           CHAR(36)     NOT NULL,
  action_id        CHAR(36)     NOT NULL,
  parent_action_id CHAR(36)     NULL,      -- the task action this ran inside; NULL only for the run itself
  decision_id      CHAR(36)     NULL,      -- NULL for the run, and for pre and post actions

  run_name         VARCHAR(255) NOT NULL,  -- the name of the task that was run
  task_name        VARCHAR(255) NOT NULL,
  controller       VARCHAR(255) NULL,

  action_type      VARCHAR(16)  NOT NULL,  -- tool, task, message, invoke, wait, cancel, complete, reject
  tool             VARCHAR(255) NULL,
  reasoning        MEDIUMTEXT   NULL,
  input            JSON         NULL,

  status           VARCHAR(16)  NOT NULL,  -- running, finished, failed, cancelled, rejected (tasks only)
  output           JSON         NULL,
  error            MEDIUMTEXT   NULL,

  started_at       DATETIME(6)  NOT NULL,  -- UTC
  ended_at         DATETIME(6)  NULL,      -- UTC; NULL while running
  metadata         JSON         NULL,      -- the model and tokens of the decision, the same for each of its actions

  PRIMARY KEY (run_id, action_id, status),
  KEY idx_started (started_at)
) DEFAULT CHARSET = utf8mb4;
```

#### CSV
The file follows RFC 4180, with every value quoted. Only a null is not: it is a bare `NULL`. To load it:

```sql
LOAD DATA LOCAL INFILE 'run.csv' IGNORE INTO TABLE holliday_run_log
CHARACTER SET utf8mb4
FIELDS TERMINATED BY ',' ENCLOSED BY '"' ESCAPED BY ''
LINES TERMINATED BY '\r\n'
IGNORE 1 LINES;
```

#### Webhook
Each row is sent as JSON, in a `POST` request of its own. If `HOLLIDAY_WEBHOOK_TOKEN` is set, it is sent as a bearer token.
A webhook that fails does not fail the run: each row is tried three times, and how many were not sent is told on stderr.

```json
{
  "run_id": "7c9e6a52-3f0b-4d1e-9a57-2b8f4c6d1e03",
  "action_id": "e2b41f7d-85c3-4a96-b0de-91f6a7c35d28",
  "parent_action_id": "7c9e6a52-3f0b-4d1e-9a57-2b8f4c6d1e03",
  "decision_id": "a90c3e15-7b4d-4f82-96e1-0c5d8f2b7a39",
  "run_name": "add-feature",
  "task_name": "add-feature",
  "controller": "junior",
  "action_type": "tool",
  "tool": "shell",
  "reasoning": "Check that the tests pass.",
  "input": { "command": "cargo test", "timeout_secs": 300, "fail_on_nonzero_exit": false },
  "status": "finished",
  "output": { "exit_code": 0, "output": "test result: ok.", "truncated": false, "session_ended": false },
  "error": null,
  "started_at": "2026-12-19 14:03:22.418093",
  "ended_at": "2026-12-19 14:03:41.907551",
  "metadata": {
    "model": "claude-sonnet-5-5",
    "usage": {
      "input_tokens": 412,
      "output_tokens": 286,
      "cache_creation_input_tokens": 1530,
      "cache_read_input_tokens": 28744
    }
  }
}
```

### Viewing a live run
You can watch the task being worked on live by adding `--watch` (`holliday run --watch task.toml`). This will display
an interface where you can follow along and watch the controllers work on the task.


## Config
A configuration file is written in TOML and requires three object types: `task`, `controllers` and `tools`.
Examples configs are provided under `examples/`, and configuration fields can be looked up with `holliday explain {object}`


When writing a config, try to have most of the logic structured with `PreActions` and `PostActions`. The main task should
give the controllers freedom, but `PreActions` and `PostActions` allow you to engineer the context window and create multi step tasks.
