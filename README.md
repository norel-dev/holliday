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



### Controllers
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

### Tools
A tool can be set up under any name, and more than once with different settings. 
Run `holliday explain tools.{type}` for everything a tool takes.

##### Supported Tools:
###### Read
Reads text files inside `dir`, and opens images (PNG, JPEG, GIF and WebP) for the model to look at.

Images can have at most 7.5 MB, and need a model that takes images. They are not resized, so a provider may refuse one whose dimensions are too large: Claude takes at most 8000 pixels per side, and less once a request has more than 20 images. Only the controller that read an image sees it: logs and other controllers get its path.
```toml
[tools.read_code]
type = "read"
dir = "."
```

###### Search
Searches the files inside `dir` with a regular expression, or lists them. Files ignored by git are left out.
```toml
[tools.search_code]
type = "search"
dir = "."
```

###### Edit
Creates text files inside `dir`, and edits them by replacing exact text.
```toml
[tools.write_docs]
type = "edit"
dir = "docs"
```

###### Fetch
Fetches a URL, and gives web pages as text.
```toml
[tools.fetch_rust_docs]
type = "fetch"
# Subdomains and wildcards are allowed too.
allowed_hosts = ["docs.rs", "doc.rust-lang.org"]
max_bytes = 100000
```

###### HTTP
Calls one endpoint of an API, whose URL and API key are fixed in the config. The controller only gives the params, which are sent
in the query string, the body, and the paths of files to upload. A response that is not a success fails the action.
```toml
[tools.create_ticket]
type = "http"
description = "Creates a ticket."
method = "POST"
url = "https://api.example.com/tickets"
# Sent as `Authorization: Bearer <key>`, or as it is in the header that
# `api_key_header` names. Controllers are not shown it, but a `shell` or
# `command` tool runs with holliday's environment, and may give it away.
api_key_env = "TICKETS_API_KEY"
# What the controller is told of the body, which it must give. Leave out to take none.
body = "An object with the `title` of the ticket and its `text`, in markdown."
timeout_secs = 30
max_bytes = 100000

# The params the controller may give, and what it is told of each.
[tools.create_ticket.params]
notify = "The email of someone to notify."
```

The body is sent as JSON, unless `body_format` says otherwise: `form` sends its fields as a URL-encoded form, and `multipart` as
`multipart/form-data`. With `multipart`, a `dir` lets the controller upload images and other files from inside it, up to 25 MB per
request. Say in the `description` which form fields take a file.
```toml
[tools.upload_screenshot]
type = "http"
description = "Attaches a screenshot to a ticket. Give the image as the file `file`."
method = "POST"
url = "https://api.example.com/attachments"
body = "An object with the `ticket_id` to attach it to."
body_format = "multipart"
# Everything in here can be sent to the endpoint. Leave out to take no files.
dir = "screenshots"
```

###### Shell
Runs any command in a bash session, which is kept from one command to the next.
```toml
[tools.shell]
type = "shell"
# Only where the session starts: commands can reach everything your user can.
dir = "."
timeout_secs = 120
max_output_bytes = 30000
```

###### Command
Runs one binary (no shell). You choose the binary and its arguments, and which flags a controller can add.
```toml
[tools.screenshot]
type = "command"
description = "Takes a screenshot of a web page and saves it to page.png."
binary = "chromium"
args = ["--headless", "--screenshot=page.png"]
dir = "."
timeout_secs = 60
max_output_bytes = 30000
fail_on_nonzero_exit = true
# Lets the controller add any arguments it wants. 
# Trust such a tool as much as a shell.
allow_extra_args = false

# Flags are passed in the order they are written here.
# `{}` is replaced with the value the controller gives, or with `default` if it gives none.
[[tools.screenshot.flags]]
name = "window_size"
description = "The size of the window."
args = ["--window-size={}"]
default = "1280,720"

# The controller can leave out an optional flag. Without a `{}`, a flag takes no value.
[[tools.screenshot.flags]]
name = "hide_scrollbars"
description = "Leaves scrollbars out of the screenshot."
args = ["--hide-scrollbars"]
optional = true

# With a `{}` and no `default`, the controller must give a value.
[[tools.screenshot.flags]]
name = "url"
description = "The page to capture."
args = ["{}"]
```

###### Skill
Gives a controller the instructions in a file, when the file's description says they apply.
```toml
[tools.database_skill]
type = "skill"
skill_path = "skills/database/SKILL.md"
```
