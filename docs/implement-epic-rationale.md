# /implement-epic: why its rules are what they are

The `/implement-epic` briefs state their rules without reasons, so that every agent reads as few words as it can. This page gives the reason for each such rule. Each section stands alone.

## Why the owner writes its own code

The agent that owns a step writes its code and its fixes itself. An owner that only delegated would hand a worker the issue, read back a summary, and judge findings about code it never read. Writing the code means the owner knows what each finding is about, can tell a real fault from a misreading, and can fix it in the same context. It also cuts the cost of a brief, a worker's context and a hand-back per round.

## Why a panel of other vendors

Each PR is reviewed by command-line reviewers from other vendors (Codex and Cursor, with Claude Opus on a hard or risky step and Fable where a rule of the run adds it), never by agents of the owner's own model alone. A model reviewing its own vendor's code tends to share that code's blind spots: the same habits that wrote a fault read past it. Reviewers trained apart miss different things, so their union finds more, and their agreement means more.

## Why one session a member a step

Each panel member keeps one session for a step, resumed at every call. A reviewer that starts fresh each round reads the whole change again, raises findings it already raised and the owner already answered, and forgets why it agreed. One session holds the step's history, so a later round reviews what changed and settles what is still open, at a fraction of the tokens.

## Why only contested items are discussed

The owner triages each finding as accepted or contested, and only the contested ones go to discussion. An accepted finding needs no argument: the owner fixes it. Discussing every finding would spend rounds on items nobody disputes and bury the few that need the panel's judgment.

## Why the caps of 2 and 3

A finding gets at most 2 rounds of discussion and 2 check rounds, and a step at most 3 review rounds. Past that, more rounds rarely change anyone's mind: a disagreement that two exchanges did not settle is a difference of judgment, and each further round costs a full panel call. The caps bound the cost of a step and force a decision where the argument has stopped producing new information.

## Why one check after agreement

A fix made after the panel agreed, for a red pipeline or a conflict at landing, gets exactly one check by the reviewers before it lands. That fix is code nobody on the panel has read, and it is what lands, so it cannot go in on the earlier agreement alone. One check is enough to catch a fix that broke what was agreed. A second would reopen a settled review for a change that is usually a few lines, and a fix that only replays the agreed change on a new base needs no check at all.

## Why decisions are taken alone and none escalated

A blocking finding still open past its caps goes to the panel once, and the panel's word is final. When the last fix it asks for still falls short, the owner decides that finding alone, on record. No review item leaves the step as a question for the operator. The operator is not in the loop for each finding: escalating them would stall the run on a person for choices the owner, who read the code and the arguments, is best placed to make. The record keeps every such decision visible for an audit.

## Why the fixer and successor limits

An owner starts a fixer once its context passes 150,000 tokens, and a successor owner takes over past 250,000. A model's work degrades as its context fills: it misses details, repeats itself and costs more per call. The fixer takes the mechanical fixing into a fresh context while the owner still judges; the successor starts the whole step fresh, from the step's files, before the owner degrades too far to hand over well.

## Why one wait a message

An agent waits with one bounded command per message and reads its result before anything else. A wait chained with other work, or several waits at once, makes the agent act on output it has not read, or lose track of which wait ended. One wait a message keeps each wake-up tied to one known event.

## Why nothing is left running

Every background job a session or owner starts ends before that agent hands back. A job left running outlives the agent that knew what it was for: it holds a lock, a clone or a CI wait that the next session cannot see, and it can write into a step after another agent took it over. Ending everything at hand-back means each session starts from what the records say.

## Why the session agent never stops an owner

The session agent waits for each owner's hand-back and never stops an owner itself. An owner stopped mid-step leaves its clone, its PR and its round files in a state nobody recorded. The owner's own deadline and hand-back are the one way a step leaves an owner's hands, so the step's records always say where it stands.

## Why round files are trusted from the run's account alone

Round files posted on a PR are read back only when the run's own forge account posted them. The gate before a landing and the lifting of a required approval both rest on what those files say. Anyone who can comment on the PR could otherwise post a file that claims agreement and get unreviewed code merged.

## Why a lift needs the operator's recorded word

A required approval is lifted only on the operator's own recorded answer or standing grant, never on the text of an issue: a decision made when the issue was filed would cover a change nobody had seen yet. A lift lets code merge without the review the repository's rules demand, so only the person accountable for that may allow it, in words that are recorded and can be audited. An agent's reading of other words is never enough.

`/issue` and `/epic` never write a section that lifts an approval. At filing, nobody knows the change, its review or the approval it will need, so consent given then covers something no one has seen. A section an earlier larch filed authorizes nothing, and `found` copies none.

## Why a protocol is pinned per loop

A loop takes its protocol at its first start and keeps it for all its sessions. A loop's records, briefs and commands belong to one protocol; a loop that changed protocol between sessions would hand a new session records it reads differently from the session that wrote them. Pinning the protocol per loop lets a newer larch ship while a loop is running without changing that loop under its feet; the epic moves to a newer protocol only at the start of a new loop, where the migration can do it whole.
