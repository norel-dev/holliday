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

A run prints nothing unless it fails. `-v` (or `-vv`) shows what happens along the way on stderr.

Other commands:

- `holliday verify <config>` reads a config as a run would, but runs nothing.
- `holliday schema` prints the JSON schema of a config.
- `holliday explain [key path]` explains what a part of a config takes, e.g. `holliday explain tools.shell`.

Run `holliday --help` or `holliday <command> --help` for every option.

### Exporting a run
What happens on a run can be exported as it happens, for further analysis: each decision, and each action as it starts, makes
progress and ends.

- `--export-path <file> --export-format <csv|json>` writes it to a file. CSV has a row for each event, and JSON a line for each,
  with the same fields.
- `--webhook <url>` sends each event as JSON in a POST request of its own. `HOLLIDAY_WEBHOOK_TOKEN`, if set, is sent as a bearer
  token. An event that cannot be sent is warned of on stderr, and does not fail the run.
- `--export-labels <json>` adds a JSON object of your own to every event, e.g. `--export-labels '{"ticket": "ABC-12"}'`.

Once the run is over, holliday waits until every event has been exported before it exits.

### Viewing a live run
You can watch the task being worked on live by adding `--watch` (`holliday run --watch task.toml`). This will display
an interface where you can follow along and watch the controllers work on the task.


## Config
A configuration file is written in TOML and requires three object types: `task`, `controllers` and `tools`.
Examples configs are provided under `examples/`, and configuration fields can be looked up with `holliday explain {object}`


When writing a config, try to have most of the logic structured with `PreActions` and `PostActions`. The main task should
give the controllers freedom, but `PreActions` and `PostActions` allow you to engineer the context window and create multi step tasks.
