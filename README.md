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

#### Whats the difference between claude code or codex?
Claude code, codex, open code and similar tools provide a generic, all purpose, user facing experience for a developer
to run arbitrary actions without structure. While great for a wide range of tasks, they cannot be used as basis
for "agentic" systems. In short, these tools serve a different purpose.

#### DAG Functionality?
Currently, I believe DAG/structured multi step workflows should be a seperate layer, where an actual DAG engine orchestrates
multiple runs of holliday. It is advised to use an engine like Apache Airflow or Argo Workflows, and share data through steps with
any design choice fits your need.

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

### Viewing a live run
You can watch the task being worked on live by adding `--watch` (`holliday run --watch task.toml`). This will display
an interface where you can follow along and watch the controllers work on the task.


## Config
A configuration file is written in TOML and requires three object types: `task`, `controllers` and `tools`.
Examples configs are provided under `examples/`, and configuration fields can be looked up with `holliday explain {object}`


When writing a config, try to have most of the logic structured with `PreActions` and `PostActions`. The main task should
give the controllers freedom, but `PreActions` and `PostActions` allow you to engineer the context window and create multi step tasks.
