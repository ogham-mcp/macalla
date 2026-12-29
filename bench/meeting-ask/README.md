# Ask evaluation

Twenty questions about six invented meetings: `fixtures/long-meeting.vtt` from the repository's own fixtures, and the five meetings in `fixtures/` here (standup, team meeting, decision, interview, lecture), copied from the summary template evaluation.

`questions.json` gives each question a fixture and one of two expectations:

- `expect_any`: two to four word phrases copied exactly from the transcript. The question counts as found when at least one kept quote contains at least one of them, ignoring case and punctuation.
- `expect_none: true`: the meeting does not answer the question, and no point may survive. A kept point is a false answer.

Fifteen questions are answerable and five are not.

`score.py` runs `macalla ask --json <fixture> <question>` for each question and prints each question's verdict, the number of points kept and the result. It ends with found/expected for the answerable questions and false answers for the unanswerable ones. It uses the standard library only.

```sh
python3 bench/meeting-ask/score.py --check
python3 bench/meeting-ask/score.py --macalla target/release/macalla [--extra-args "--endpoint URL --model NAME"] [--only id,id] [--out answers.json]
```

`--check` runs no model. It checks that every phrase is two to four words long and appears in its fixture. Every run makes this check first.

With no extra arguments, `macalla ask` uses Apple Intelligence on a Mac. Nothing leaves the machine unless the extra arguments pick a cloud provider.
