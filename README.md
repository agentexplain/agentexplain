# agentexplain

See what your Claude Code sessions would have cost at API rates, and where the time went, down to each prompt.

It runs on your own computer. Nothing is sent anywhere.

```
$ agentexplain analyze <session> --details

Prompt  Sent                         Responses      Time             Tools      Cost
1       2027-01-06 09:00 AM UTC-5            6    1m 16s             45.0s     $0.25
2       2027-01-06 09:04 AM UTC-5            3     49.0s             16.0s     $0.17
3       2027-01-06 09:07 AM UTC-5            1     13.0s              none     $0.05
4       2027-01-06 01:07 PM UTC-5            1     23.0s              none     $0.33
5       2027-01-06 01:08 PM UTC-5            4    1m 19s             10.0s     $0.25

Cost: $1.04, what this session would have cost at API rates
Time: 4m 0s, what the model spent on its responses
Tools: 1m 11s, running commands, reading files and so on
You: about 4h 5m, between responses, including time away
```

*Made-up session, and the output is shortened.* Prompts 3 and 4 each got one response, but 4 cost over six times as much. It came after a four-hour break, when the stored copy of the conversation had expired and had to be written again.

## Status

Early, and still changing. It works with Claude Code only, and has only been tried on Windows so far. For now, you build it yourself. The `agentexplain` package on PyPI is still a placeholder.

## Install

You need [Rust](https://rust-lang.org/tools/install/).

```
git clone https://github.com/agentexplain/agentexplain
cd agentexplain
cargo install --path crates/agentexplain --locked
```

## Use

Claude Code keeps your sessions in `.claude/projects` in your home folder, with one folder for each project and one `.jsonl` file for each session.

```
agentexplain analyze <file>              one session
agentexplain analyze <file> --details    and every prompt in it
agentexplain analyze <folder>            every session in a project
```

For a folder, you get one line for each session and a total:

```
Session   Started                      Prompts  Responses      Time              Cost
3f9a2c71  2027-01-06 09:00 AM UTC-5          5         15     4m 0s             $1.04
b04e88d5  2027-01-07 10:00 AM UTC-5          3          8     2m 7s             $0.22
71c6de09  2027-01-08 08:46 AM UTC-5          4         22    5m 20s             $1.24

Cost: $2.50, what these 3 sessions would have cost at API rates
Time: 11m 27s, what the model spent on its responses
```

Results are saved, so later runs only read what is new. Claude Code deletes old sessions after 30 days by default, but the costs of any you have analyzed are kept.

Run `agentexplain analyze --help` for the other options.

## Your data

- **What it reads:** the session files you point it at, and those of any subagents they started. They hold your whole conversation, including code.
- **What it saves:** numbers and labels, such as token counts, times, costs, model names, session IDs and where the files are. It never saves your prompts, Claude's responses, your code or your commands.
- **Where:** in one database file on your computer. The first run tells you where it is. When an update changes the database, a copy of the old one is kept next to it.
- **What it sends:** nothing. It makes no network connections.

## How far to trust the numbers

- **On a subscription plan, the cost isn't what you paid.** It is what the same work would have cost at Anthropic's published API prices, which are built in. Each result says when they were last checked.
- **It can be slightly low,** because Claude Code makes some calls that it doesn't save.
- **It would rather show nothing than guess.** Claude Code's files can change with any update. If something the cost depends on is missing, no cost is shown. If something new may not be counted yet, it says "at least".
- **Tool time can be incomplete,** and then says "at least". Your own time includes being away, so treat it as rough.

## License

agentexplain is source-available under [FSL-1.1-ALv2](https://fsl.software/), the Functional Source License. Each version becomes Apache 2.0 two years after its release.
