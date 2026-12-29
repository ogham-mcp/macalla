# How to use Macalla

Macalla turns what you say into text in whatever app you are typing in. This
page covers the desktop app on macOS: dictating, what the small window at the
bottom of the screen tells you, and the settings that decide where your words
go. On Windows the pages are the same. A meeting there records your microphone
only, and there is no Apple Speech, Apple Intelligence or Apple translation.

## Before the first dictation

Macalla needs three macOS permissions, and a checklist walks you through them
when it first opens:

- **Microphone**, to hear you.
- **Input Monitoring**, to notice when you hold the shortcut.
- **Accessibility**, to paste into other apps.

The checklist also asks which speech model to use, and downloads the model
that tells speakers apart. You can skip that download.

If you turned one down, macOS will not ask again on its own. Turn it on in
System Settings, in the pane the checklist names.

## Dictating

1. Put the cursor where you want the text.
2. Hold **Right Option** and speak.
3. Let go. The text is pasted where the cursor is.

To throw a dictation away, press **Esc** twice in a row, click the **×** at
the right of the overlay, or choose **Cancel Dictation** from the menu bar
icon, before the text is pasted. Nothing is pasted and nothing is kept. Esc
twice works while you are still holding the shortcut; the **×** is not shown
until you let go.

A single dictation can run for up to 5 minutes. If you keep talking past that,
Macalla stops and says "Stopped at the 5-minute limit. Anything after it was
not heard."

You can also start a dictation from the menu bar icon, with **Start
Dictation**. While a dictation runs, that item reads **Stop Dictation**, and
**Cancel Dictation** appears below it. To change the shortcut, use the
**Shortcut** card on the **Dictation** page and pick another key from the list,
or choose **Record a key…** and press the key you want. The shortcut is a
modifier key held on its own — such as Shift or Control, or on macOS Option, Command or Fn.
Macalla uses a single held key, rather than a typed combination, so the
shortcut keeps working everywhere — even while you type a password, where the
system hides ordinary keys from apps. Combinations such as Option with Shift
are planned for macOS. The menu's **Microphone** submenu lists "System default" and then every microphone
connected, and ticks the one in use; choosing another there does the same
thing as the Microphone card on the **Dictation** page.

## What the overlay tells you

While you speak, a small window at the bottom of the screen shows a waveform
and the words Macalla has heard so far. Each bar turns amber when you are
loud, and red when you are close to distorting; if you see red, move back
from the microphone or turn its input level down. The **×** at the right of
the waveform throws the dictation away, until the text is pasted. While
Macalla is still listening, a teal **✓** beside it stops the dictation and
pastes the text, as **Stop Dictation** does. Neither shows while you are
holding the shortcut key; the ✓ is for a dictation started from the menu bar.

The right of the bottom row names who your words are sent to: the cloud
transcription service, if you use one, and the provider that tidies your text,
if Enhancement is on. With several cloud models ticked, it names the first
provider and counts the others, such as "OpenAI +1". If something you chose
can't be used, the label says so, for example "Parakeet · OpenAI needs a key":
Parakeet is hearing you, and OpenAI tidies nothing until you add its key. With
transcription on your Mac and Enhancement off, the right-hand side is empty.
The label does not tell you whether the pasted text was already tidied.

Other messages you may see in the overlay:

- **"No speech detected."** Macalla heard nothing it could turn into words, so
  nothing was pasted.
- **"Waiting for {provider} (N s)"**, for example "Waiting for ElevenLabs
  (3 s)". You use a cloud transcription service, and Macalla is waiting for its
  answer. If History is on, it may add "What this Mac heard is in History."
  If you start another dictation now (hold **Right Option** again, or choose
  **Start Dictation**), Macalla still waits for the answer, then pastes it
  without waiting for Enhancement and starts the next one. With History on,
  Enhancement still tidies it, and the tidied text replaces it in History. With
  History off, Enhancement is skipped for it.
- **"Enhancing…"**, shown on the left of the bottom line. Enhancement is on,
  and Macalla waits up to 5 seconds for the tidied text before it pastes, and
  your words stay on screen while it waits. If you start another dictation now,
  this one is pasted straight away without Enhancement, and the next one
  starts. If its tidied text arrives, it replaces the pasted text in History,
  if History is on.
- **"Pasted without Enhancement."** Enhancement did not finish within 5
  seconds, or it failed, so your words were pasted without waiting for it. If
  the tidied text is still on its way and History is on, it says "Pasted
  without Enhancement. If it finishes, History will have the enhanced text."
  It can still time out or fail, and then History keeps what was pasted. If
  the dictation also stopped at the 5-minute limit, the overlay says that
  instead, and the tidied text still replaces it in History if it arrives.
- **"Not pasted, because another app is in front. It is in History."** You
  switched to another app while Macalla was waiting for a cloud service or for
  Enhancement, so it did not paste into the wrong place. Clicking a Macalla
  window, such as Settings, during the dictation and leaving it in front counts
  as switching. If History is off, the second sentence says it was not kept.

Macalla pastes through the clipboard and puts back what you had on it
afterwards. If it can't paste, it types the text instead, which is slower.

If the text could not be pasted at all, Macalla says "This text could not be
pasted. Try again."

## Transcription: what hears you

Transcription turns your speech into text. Choose it on the **Models** page.

- **Apple Speech** runs on your Mac and is the default. It needs no download.
- **Downloadable models** also run on your Mac: Parakeet, Nemotron, Whisper,
  Cohere Transcribe 2, Cohere Transcribe 2 Nano and Voxtral Mini 4B Realtime.
  Each is downloaded once from the Models page. Voxtral Mini 4B Realtime is the
  largest: a 2830 MB download, and about 4.4 GB of memory while you dictate.
- **Cloud services** (OpenAI, Gemini, Mistral, OpenRouter, ElevenLabs and
  Cohere) send your recording to that company. They are off until you add your
  own key for the provider under **Providers**. Keys stay in your Mac's
  Keychain and are never shown again.

A downloaded model is unloaded after 5 minutes without a dictation, to free
its memory, and loaded again at the next one. To change the time or keep the
model loaded, use **Unload model** on the Engine card. If you press the
shortcut while a downloaded model loads, the overlay says so. Start speaking
when it says Listening. The first load on a Mac can take ten seconds or more.

### Graphics card (Windows)

On the **Models** page, turn on **Use the graphics card** to run speech models
on it. It can be faster for some models. It is off by default, because some
graphics drivers can make Macalla close. It takes effect after you restart
Macalla, which then runs the speech model once on the card as it starts.

If Macalla closes while a model is starting on the card, or closes
unexpectedly twice in a row while using it, it turns the card off by itself
at the next start and says so on the **Models** page. You can turn it on
again.

### Speaking another language

Macalla has no language setting yet: it asks the engines on your Mac for
English. Only Parakeet hears the language you speak whatever it is asked
for, so choose **Parakeet** to dictate, or to record a meeting, in another
language.

- **Parakeet** writes any of its 25 European languages as spoken: Bulgarian,
  Croatian, Czech, Danish, Dutch, English, Estonian, Finnish, French, German,
  Greek, Hungarian, Italian, Latvian, Lithuanian, Maltese, Polish, Portuguese,
  Romanian, Russian, Slovak, Slovenian, Spanish, Swedish and Ukrainian.
- **Apple Speech** and **Nemotron** listen for English. Speech in another
  language comes out garbled or with words missing.
- **Whisper Large v3 Turbo** knows 100 languages. It has been tested here
  in English, German, French, Spanish, Italian and Polish. What it writes
  for speech in another language, when Macalla asks it for English, has
  not been measured.
- **Whisper Small (English)** and **Whisper Medium (English)** hear English
  only.

To turn a meeting in another language into English, record it with Parakeet,
then translate it on the **Files** page.

## Enhancement: what tidies your words

After the dictionary has fixed your words, Macalla's own tidying runs: rules
that remove fillers such as "um", collapse a stutter into one word, and turn
spoken punctuation such as "comma" into the mark. Enhancement can then tidy
punctuation and capitals with a language model. It is optional. Choose it on
the **Enhancement** card:

- **Off**: only the dictionary and Macalla's own tidying. Nothing is sent
  anywhere.
- **Apple Intelligence**: tidies your words on this Mac.
- **Ollama or another server**: a server on this Mac, or on another computer
  on your own network, tidies your words.
- **Cloud models**: models from the providers you have saved a key for. Your
  words are sent to them.

With cloud models you can tick more than one, then press **Use these models**.
They are asked in the order you ticked them: the first is asked first, and if
it fails, the next takes over. To change the order, remove a model and tick it
again. The card then shows which models are in use, such as "In use: OpenAI
gpt-5.4-mini, falling back to OpenAI gpt-5.4-nano".

With Enhancement on, Macalla waits up to 5 seconds for the tidied text before
it pastes, and the overlay says "Enhancing…" on its bottom line. If
Enhancement has not finished by then, or it fails, your words are pasted
without it. When it finishes later, it replaces that dictation's text in
History, if History is on. With Enhancement off, your words are pasted
straight away.

Apple Intelligence and a server on this Mac tidy your words while you speak.
Your own server on another computer, or a cloud model, is sent your words at
most once, when they are ready: when you let go of the key, or when your cloud
transcription service answers. If you change Enhancement during a
dictation, a server on another computer or a cloud model is sent nothing more
for it, while Apple Intelligence and a server on this Mac finish the dictation
they started.

### Meeting summaries on your own server

Meeting summaries are written by your Enhancement choice, unless you choose a
notes model. The **Notes model** card on the Models page lists three models
measured for summaries, each with its size, its licence and the command that
puts it on an Ollama server. On a Mac with less than 16 GB of memory, a server
on this Mac can use only Gemma 4 E2B; for the other two, use a server on
another computer. Macalla
doesn't download them: press **Copy**, run the command in Terminal on the
computer that runs Ollama, then enter that server's address and press
**Check**. A model the server has is marked **Ready**, including Qwen 3.5 4B
pulled earlier under its older tag; press **Use for
summaries** to write summaries with it. Dictation is not changed. Press **Use
Enhancement instead** to go back.

## History

History keeps what you dictated, in a file on this Mac. It is never sent
anywhere. Audio from a dictation is never saved.

Each entry shows the final text: after the dictionary, Macalla's own tidying
and Enhancement, if it's on. When speech recognition's own words were different, they
appear underneath as "Heard:". That is what was heard before any of those
changes, not the text Enhancement was given.

Choose how long History keeps things: until Macalla quits, for 1, 7 or 30
days, or not at all. Thirty days is the default and the longest. Turning
History off erases what was kept before.

If a cloud transcription service failed to answer, the latest dictation's row
offers **Send again**. It works only until your next dictation starts, because
Macalla lets the recording go then. Starting a dictation while Send again is
waiting stops that wait: the new dictation goes ahead, and the row keeps what
this Mac heard.

## Files

The **Files** page works on a whole meeting rather than a dictation. Open an
audio recording to have it transcribed, or open a transcript you already have
(`.txt`, `.vtt` or `.srt`). Then you can tidy it with your Enhancement choice,
and summarise it into key points, decisions and action items. Copy the result,
or save it as text, WebVTT, SRT or Markdown to your Downloads folder.

To translate a transcript, choose a language under **Translate into** on the
**Translation** card and press **Translate**. The copy is made on this Mac,
turn by turn, and the original stays as it is. Apple's translation needs the
pair of languages installed on your Mac.

A recording or transcript you open one at a time is also kept under
**Meetings**, until you delete it there. Files heard in a batch are not.
Nothing from the Files page is written to History. One file is worked on at a
time.

## Live meetings

A live meeting turns a call, or a meeting in the room, into text while it
happens. Choose **Start meeting** at the top of the sidebar. The recording
shows on the **Meetings** page.

While a meeting records, a small pill sits at the right edge of the screen,
above other windows. Click it for the live transcript, **My notes** and
**Finish**.

Macalla hears two things at once. Your microphone is shown as **You**, and the
sound your Mac plays, such as the other side of a video call, is shown as
**Others**. The meeting is heard by the speech engine on this Mac, even when
you have chosen a cloud provider for dictation. While the meeting runs, its
sound is saved on this computer in short pieces, so that if Macalla closes
unexpectedly what was said can be rebuilt the next time it starts. Once the
meeting is in your library, Macalla hears its sound again for a better
transcript, then deletes it, unless you keep meeting recordings (see
[General](#general)). If it can't be heard again, Macalla tries at the next
launches and the meeting's page says so. Unless you keep meeting recordings,
the page also says until when the sound stays, and it is deleted a week after
the meeting ended. A meeting you discard has its sound deleted at once. A
rebuilt meeting is marked **Cut short**, since its last moments may be
missing. If a meeting still can't be rebuilt after three launches, the Files
page says so; its sound is deleted a week after the first try, or sooner if
you choose **Delete now**.

On Windows, a live meeting records your microphone only. The transcript names
no speakers, and there are no live speaker labels.

**The first time.** macOS asks whether Macalla may record the sound your Mac
plays, with the reason "To hear the other side of a call you record as a
meeting." Allow it. If you declined, open System Settings, choose Privacy &
Security, then Screen & System Audio Recording, and turn Macalla on. Macalla
asks to record audio only, never your screen. Then start the meeting again.

**While it records**, the page shows how much it has heard and whether each
side is coming through. If the call has made no sound after 15 seconds, the
page says so and points you to that permission. If Macalla cannot open the
sound your Mac plays, the meeting hears your microphone alone, and the page
tells you.

Dictation is off while a live meeting records, and **Send again** in History
says to stop the meeting first. Both work again as soon as the meeting ends.

**Who spoke.** With the speaker separation model, the other side's speakers
show as **Speaker 1**, **Speaker 2** and so on, in the order they first speak,
up to eight. Download it from the Models page, or from the line at the top of
the Meetings page. The labels appear live only on a computer fast enough to
keep up; on a slower one the other side shows as **Others**, and a recording
you open on the Files page is labelled after it is heard. Once a meeting has
ended, click a speaker's name in its transcript to rename it. The new name
shows everywhere in that meeting, and in anything you copy, save or summarise
from it. Give two speakers the same name and they become one. To fix a single
line, use **Change speaker** beside it and pick another speaker, or Others.

Macalla doesn't remember voices. Speaker numbers, and the names you give them,
belong to that one meeting. Nothing about a voice is kept to recognise someone
in another meeting. A meeting's sound is deleted once its transcript is ready,
unless you keep meeting recordings.

**Ending it.** Choose **Finish** to keep what was heard, or **Discard** to
throw it away. A kept meeting opens on its own page under **Meetings**, with
its transcript, your notes, a summary and **Ask**, and **Copy** to copy it.
The same meeting is also on the Files page, where you can tidy it or save it
as text to your Downloads folder. Nothing from a live meeting is written to
History.

**If Macalla quits while a meeting records**, it writes what was heard to a
file on this Mac as it closes. The next time Macalla opens, the meeting is kept
under **Meetings** and offered back on the Files page. It stays on the Files
page until you copy it, save it or clear it. If Macalla could not finish hearing
the last part before it closed, the page says the last part may be missing. When
more than one meeting was held this way, they come back one at a time, oldest
first.

### From the command line

`macalla live-meeting` records from your microphone only. To record the other
side of a call, use the desktop app: see
[Known behaviours](known-behaviours.md).

- On macOS and Linux, press **Enter** or **Ctrl-C** to stop and print what was
  heard.
- Press **Ctrl-C** a second time to throw the meeting away instead, and a
  third time to end the program at once.
- A script or an agent stops the meeting and keeps it by sending `SIGINT`,
  as Ctrl-C does. `SIGTERM` also stops and keeps it.
- On Windows, **Ctrl-C** ends the program at once and keeps nothing. Press
  **Enter** to stop and print what was heard.
- Add `--json` for the turns as JSON, and `--device` to choose a microphone
  by the name `macalla devices` lists.

## The Meetings page

The **Meetings** page is your library, grouped by day. Live meetings are kept
there, and so are files you open one at a time on the **Files** page.

- **Folders.** Use **Add to a folder** on a meeting's page. Choose a folder in
  the sidebar to see only its meetings.
- **Search.** Type words or "a phrase" in **Search meetings**. You can filter
  with `speaker:name`, `with:name`, `folder:name`, `before:2026-12-31`,
  `after:2026-12-01`, and `longer:30` or `shorter:30` (minutes).
- **Rename.** Change the title on the meeting's page.
- **Copy.** **Copy** puts the transcript on the clipboard, with your notes
  above it.
- **Summaries.** On the **Summary** tab, press **Summarise with …**, which
  names where it goes. The transcript and your notes are sent there. You get key
  points, decisions and action items.
- **Action owners.** Choose who will do each action item.
- **Follow-up.** **Follow-up** drafts a message from the decisions and actions.
  Copy it, then change it before you send it.
- **Trash.** **Move to Trash** keeps a meeting for 30 days, so you can restore
  it.
- **Import from Otter…** brings in a transcript you exported as `.txt`. It is
  kept as a meeting with no recording. If a summary provider is chosen, the
  summary starts straight away, so the transcript is sent to that provider. The
  card names the provider before you choose the file.

## Asking about meetings

You can put a question to one meeting, with the **Ask** tab on its page, or to
several, with **Ask your meetings** on the Meetings page. The answer is at most
five short points, each with a quote from what was said.

Questions go to whatever writes your summaries: the notes model if you chose
one, and your Enhancement choice if not (see [Meeting summaries on your own
server](#meeting-summaries-on-your-own-server)). With several cloud models
ticked, the next one is asked if one fails. With Enhancement off and no notes
model, choose a provider first.

**Ask** on one meeting sends that meeting's whole transcript, in parts if it is
long, with the speakers' names and your question.

**Ask your meetings** looks through every meeting, or the folder you are
viewing, for your question's words. It sends your question and only the lines
that hold those words, in what was said or in a speaker's name, with those
speakers' names, from up to five meetings. A question needs a word of three or
more letters or digits, and spaces between its words. If no meeting has the words, or
they are in too many meetings to tell which to read, nothing is sent. The page
then names the meetings whose lines were sent, even if you stop the question
or it fails part way.

Neither sends your notes or a meeting's title. Macalla shows the answer on the
page and doesn't save the question or the answer.

To put a question to a transcript file, use
`macalla ask <file> "<question>"`, with the same provider options as
`macalla summarise`.

## Dictionary

The **Dictionary** page holds words Macalla should get right, such as product
names and technical terms. For each term you can list what speech recognition
tends to hear instead, under **Heard as**: "Macalla" can be heard as "Makala",
for example. Macalla then replaces what it heard with the term. It also catches a close mishearing of a term, but only
when both the sound and the spelling are a near match.

## General

The **General** page holds three settings: **Open Macalla when you log in**,
**Meeting recordings** and **Save meetings as Markdown**.

**Open Macalla when you log in** is off until you turn it on.

When it's on, Macalla starts each time you log in and waits in the menu bar,
without opening a window. If setup isn't finished yet, the checklist opens
instead, as it does on any launch.

The setting is a file in `~/Library/LaunchAgents`. Turning the switch off
removes it.

**Meeting recordings** keeps a live meeting's sound on this Mac with the
meeting once its text is ready. It is off until you turn it on. While it's on,
a meeting's page says its recording is kept, and the sound stays until you
delete the meeting for good. Moving a meeting to the Trash keeps its
recording, so restoring the meeting brings the sound back with it. Deleting it
from the Trash, emptying the Trash, or the Trash clearing it after 30 days
deletes the recording too. Discarding a meeting still deletes its sound, and
so does Macalla quitting while the meeting records. Turning the setting off
deletes the recordings kept so far.

**Save meetings as Markdown** writes each meeting to a file in a folder you
choose. It is off until you turn it on. A synced folder sends the file off this
computer.

## When something looks wrong

[Known behaviours](known-behaviours.md) lists things you may notice, why they
happen, and what to do about them.
