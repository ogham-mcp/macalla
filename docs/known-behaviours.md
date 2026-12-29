# Known behaviours

Things you may notice while using Macalla, what causes them, and what to do
about them. Most come from your hardware or the operating system rather than
from Macalla itself; a few come from the fixed rules Macalla uses to tidy your
words. Written so each entry can be lifted into the website's questions page as
it stands. Every figure states the machine it was measured on.

## Apple Intelligence leaves most of a long Chinese, Japanese, Korean or Vietnamese meeting unsummarised

**What you notice.** You ask for a summary of a meeting held in Chinese,
Japanese, Korean or Vietnamese, with Apple Intelligence chosen on the
Enhancement card. Most of the summary is missing: any part of the meeting longer than
about 1,900 characters can come back with an error, and one longer than about
3,800 always does. A short meeting, or a short part at the end of a long one,
is still summarised.

**Why it happens.** Apple's on-device model can take 4096 tokens at a time,
counting the instructions, the transcript and its reply together. That is
Apple's figure, not a measurement of ours. The instructions leave about 3,800
tokens. Macalla plans to use about half of those, about 1,900, for each part of
the transcript and leave the rest for the reply, so it cuts a meeting into
parts of up to about 5,750 characters: about 1,900 tokens where a token is
three or four characters, as Apple describes English. In Chinese, Japanese,
Korean and Vietnamese a token is about one character, so the same part is
nearer 5,750 tokens. A part longer than about 3,800 characters cannot fit at
all, even before the reply. One longer than about 1,900 characters fits only if
the reply is short, and fails whenever the reply needs more than the room
left. Counting each part's tokens before sending it would fix this, and is
planned for a later phase.

**What to do.** For these meetings, choose a cloud model with a larger context
on the Enhancement card. It summarises them in parts of the same size.

## A phrase you repeat on purpose can lose a copy

**What you notice.** You say a short phrase more than once on purpose, such as
counting "one two three one two three one two three", and the pasted text has
one copy fewer: "one two three one two three".

**Why it happens.** When people restart a phrase they often say it twice, as in
"we need to we need to ship", and Macalla removes the extra copy. From the words
alone it cannot tell a stumble from a repeat you meant, so it treats every
repeat the same way:

- A run of one to three words said again straight away is removed in pairs: two
  copies become one, three become two, and four usually become two.
- A single word said twice is removed only if it is a short everyday word, such
  as "the", "to", "it" or "we". "very very good" and "azure azure" stay as you
  said them.
- The copies must follow each other directly. A comma, dash or full stop between
  them keeps every copy.

**What to do.** When a repeat matters, put punctuation between the copies, for
example by saying "comma" after each one, or check the pasted text.

## Bluetooth headset microphones make playback thinner while you dictate

**What you notice.** You are listening to music or a podcast through Bluetooth
headphones, such as AirPods, and they are also the microphone Macalla listens
through. When you start dictating, the audio cuts out for a moment and comes
back thinner, sometimes a little louder. About three seconds after you finish,
it returns to normal.

**Why it happens.** A Bluetooth headset has two ways of working. For playback
it uses a high-quality stereo mode. As soon as any app records from its
microphone, the headset switches to a headset mode that carries your voice and
the audio at the same time, at lower quality. It switches back once recording
stops. This is how Bluetooth headsets work. Another dictation app we tested
behaves the same way, and we know of no way to avoid it while the headset's own microphone
is recording. Macalla is open source: if you find one, an issue or a pull
request is welcome.

**What to do.** Keep the headphones as your output and choose your Mac's
built-in microphone, or another wired or USB microphone, on Macalla's
Microphone card. Playback then stays as it is while you dictate.

**What we measured.** On a MacBook Pro (Apple M1 Pro), macOS 26.6.2, with
AirPods Pro, on 12 September 2026:

- Recording from the AirPods microphone switched their playback from 48,000 Hz
  to 24,000 Hz within a fifth of a second of recording starting.
- After recording stopped, playback was back at 48,000 Hz about two seconds
  later, and audio resumed about three seconds later.
- With the MacBook's built-in microphone chosen instead, playback stayed at
  48,000 Hz throughout.
- Another dictation app recording from the same AirPods produced the same
  switch.

While the headset is in that mode its microphone also runs at 24,000 Hz.
Macalla converts every microphone to 16,000 Hz before recognition, so that rate
is enough for the speech engine. Whether Bluetooth's compression of the
microphone audio changes how accurately your words are recognised has not been
measured.

## Without headphones, the other side of a call can appear under You as well

**What you notice.** In a live meeting on a call, some of what the other
people said appears twice: once under **Others**, and again under **You**.

**Why it happens.** A live meeting hears your microphone and the sound your Mac
plays as two separate streams. When the call plays through your Mac's
speakers, your microphone hears it too, so the same words reach both streams.
Macalla does not remove the repeats, because text that repeats what someone
else said can also be something you really said, such as reading a point back
to agree to it. Removing it would delete your words without telling you. How
often this happens, and with which microphones, has not been measured.

**What to do.** Wear headphones for calls you record as a live meeting. The
call then reaches Macalla only as **Others**.

## Disconnecting or switching headphones can end a live meeting early

**What you notice.** A live meeting stops on its own and the Files page says
why: for example that a device went away, or that the call's sound changed,
as it does when headphones connect. The transcript up to that moment is kept.

**Why it happens.** Macalla hears each side through a device, and when a device
disappears, or the sound your Mac plays changes format, it cannot go on
hearing that side correctly. Rather than carry on with audio it can no longer
trust, it ends the meeting and keeps everything it had already heard. A short
break in the sound, too brief to change anything, is filled with silence
instead, so the meeting carries on and each side keeps its place in time.

**What to do.** Choose your microphone and headphones before you start a
meeting, and leave them connected until you stop it. If a meeting ends early,
start a new one: the text you already have stays on the Files page until you
copy, save or clear it.

**What we saw.** On a Mac mini (Apple M1), macOS 27.0, on 23 September 2026:
disconnecting AirPods during a live meeting ended it, and the words heard
before the disconnect were kept.

## Over a long live meeting, the two sides' timings can drift slightly apart

**What you notice.** Late in a long meeting, a reply under **Others** can
appear a moment before or after the words under **You** that it answers.

**Why it happens.** Your microphone and the sound your Mac plays are timed by
two different clocks, and no two clocks run at exactly the same speed. Over a
long meeting the small difference adds up. Macalla does not correct for it.
How far apart the two sides drift has not been measured.

**What to do.** Nothing needs doing: the words are unaffected, only the order
of two turns that are close together. When a reply looks out of place late in
a long meeting, read it with the turn next to it.

## A live meeting from the command line hears only your microphone

**What you notice.** `macalla live-meeting` records you, but not the other side
of a call playing on your Mac.

**Why it happens.** macOS decides who may record the sound your Mac plays by
the app that started the program. For a command run in a terminal, that is
the terminal, and a terminal is not set up to ask for that permission, so
macOS gives it silence. The command says it records your microphone only.

**What to do.** Record calls with **Start meeting** in the desktop app, which
asks for the permission itself.

**What we saw.** On a Mac mini (Apple M1), macOS 27.0, on 21 September 2026: a
program run from a terminal received the sound the Mac was playing as silence,
and macOS's own log showed it refusing the terminal, which had not asked for
the permission.

## Dictating while several files are being heard can be slower

**What you notice.** You drop several files on the Files page and dictate
while they are being heard. The dictation takes longer than usual to appear.

**Why it happens.** Macalla hears the files on the same speech engine that
dictation uses, rather than loading a second copy of it, so a dictation can
wait behind the part of a file the engine is hearing. We have not measured how
much longer it takes.

**What to do.** Wait for the files to finish, or press Stop on the Files page.
Files already saved stay saved.

## Changing the speech engine while several files are being heard

**What you notice.** You change the speech engine while the Files page is
hearing several files. The recordings that were still waiting are not heard,
and each says the engine was changed.

**Why it happens.** A batch of files is heard on the one engine it started
with, so none of its files is heard on a different engine without a word. A
batch never loads a second engine of its own; the file being heard when you
switch finishes on the old one. Transcript files, which need no engine, are
still read and saved.

**What to do.** Choose or drop the recordings that were not heard again, and
they are heard on the new engine.

## Apple Speech can hear a technical name differently each time

**What you notice.** Apple's speech engine writes an unfamiliar name, such as
Kubernetes, a little differently from one dictation to the next, and it does
not take hints from your dictionary.

**Why it happens.** The dictionary fixes a name only when it has seen that
spelling before, so some get through.

**What to do.** Parakeet, chosen on the Models page, hears technical names more
consistently. You can also add a mishearing to the name on the Dictionary page
whenever you see one.

## Macalla pauses Espanso while it pastes

**What you notice.** If Espanso is running on a Mac, it is switched off for
about a second each time Macalla pastes a dictation, then switched back on.
Your snippets do not expand during that second. If you had switched Espanso
off yourself, it is on again after you dictate, because Espanso has no way to
say whether it was off.

**Why it happens.** Without the pause, a dictation could land twice where you
were typing: first a copy missing its last two characters, then the whole
sentence. On a MacBook Pro (M1 Pro, macOS 26) with Espanso 2.4.1 running, that
happened to three of six dictations made a few seconds apart. Macalla pastes
each dictation once, with a single Cmd+V; logging every Cmd+V that reached the
keyboard showed one per dictation, all Macalla's own. The second copy came
from Espanso, a text expander that watches and types keystrokes. With Espanso
quit, or paused around the paste, the same dictations arrived once each:
twenty-five of twenty-five with the pause.

Macalla only asks a running Espanso to pause and resume, with Espanso's own
`espanso cmd disable` and `espanso cmd enable`. It never starts Espanso,
installs it, or sets it to open at login.

**What to do.** Nothing. If Espanso stays off after a dictation, run
`espanso cmd enable` and tell us.

## On Windows, Macalla cannot paste into a program running as administrator

**What you notice.** You dictate into a program that you opened with "Run as
administrator", such as an administrator Command Prompt. Nothing appears in
it. The overlay finishes as usual.

**Why it happens.** Windows does not let an ordinary program send keystrokes
to a program running as administrator. Macalla runs as an ordinary program,
so its Ctrl+V does not reach that window.

**What to do.** Your dictation is in History: copy it from there. Or open
the program without "Run as administrator" when you want to dictate into it.

## The graphics card helps some speech models and not others (Windows)

**What you notice.** With **Use the graphics card** on, Parakeet is faster and
Cohere Transcribe 2 Nano is not. Macalla takes a moment longer to be ready
after it starts, because it runs the speech model once on the card first.

**Why it happens.** The card's first run of a model is slow while it gets
ready, so Macalla does that run as it starts rather than on your first
dictation. Why Cohere Transcribe 2 Nano gains nothing has not been
established.

**What to do.** The setting is off by default. Turn it on for Parakeet. With
Cohere Transcribe 2 Nano, leave it off. It takes effect after a restart. If
Macalla closes while a model is starting on the card, or closes unexpectedly
twice in a row while using it, it turns the card off by itself at the next
start and says so on the Models page.

**What we measured.** On Windows 10 Pro (AMD Ryzen 5 1600, AMD Radeon RX 590),
on 28 December 2026, with a handful of dictations. After the first dictation,
Parakeet was about 2 times faster on the card than on the processor. Cohere
Transcribe 2 Nano was no faster. The figures are in [benchmarks](benchmarks.md).

## On Windows, a live meeting hears only your microphone

**What you notice.** The other people on a call are not in the transcript,
unless your microphone picks them up from the speakers. The transcript names no
speakers.

**Why it happens.** Macalla can hear what Windows plays, but that stays off
until it has been checked on a real call. The speaker separation model tells
apart the voices on the other side of a call, so on Windows it labels only
recordings you open on the **Files** page.

**What to do.** Nothing can be done in Macalla yet. On speakers rather than
headphones, your microphone may pick up some of the other side. Those lines name
no speaker either.

## Speaker labels may not appear live

**What you notice.** In a live meeting on a Mac, the other side shows as
**Others**, or the labels stop part way.

**Why it happens.** Macalla times the speaker model on your computer. If it
cannot keep up, there are no live labels. If it falls behind during a meeting,
it stops labelling for the rest of it. Once the meeting has ended and Macalla
hears it again, it can still be labelled. A recording opened on the Files page
is labelled after it is heard.

**What to do.** Nothing needs doing. You can also set a line's speaker by hand
with **Change speaker**.

**What we measured.** Macalla times itself with a three-second clip, which reads
lower than a long meeting. On that clip an Apple M1 took 0.026 to 0.028 seconds
of work for each second of sound, and an AMD Ryzen 5 1600 took 0.125. The limit
for live labels is 0.06.

## Meeting search misses accents, some capital letters, and unnamed speakers, and a day filter can be an hour out

**What you notice.** On the Meetings page, searching for `elodie` does not find
"Élodie", and searching for `strasse` does not find "Straße". `speaker:`
cannot find a voice you have not named ("Speaker 2" is a label, not a name). And `before:` or `after:` can put a meeting on the wrong side of a day
when it started within about an hour of midnight.

**Why it happens.** Search lower-cases both sides before comparing, which
treats "ÉLODIE" and "élodie" as the same, but it does not fold accents or
special capitals together. An unnamed voice has only a number, and the app
words that number as "Speaker 2" when it draws the page, so the name is not
stored for search to read. The day filters turn each meeting's start time into
a date using your time zone at the moment you search, not the one you were in
when the meeting happened; a meeting recorded under a different offset, across
a daylight saving change or while travelling, can land on the neighbouring day.

**What to do.** Type the name as it is written, accents included, or search for
a part of it that has none. Give a voice a name on the meeting's page and
`speaker:` will find it. For a meeting near midnight, widen the date by a day.

## A corrected owner can be replaced, and keeps the name it was given

**What you notice.** You change who will do an action item on a meeting's
Summary, then press Summarise again, and the item goes back to the owner the
summary gives it, or to no owner. Or you rename a speaker after choosing them
as an owner, and the action item still shows their old name.

**Why it happens.** A new summary is written from the transcript again and
replaces the old one whole, owners included, so a change made by hand to the
old one does not carry over. An owner is kept as the name you chose at the
time, not as a link to the speaker, so renaming the speaker later does not
change it.

**What to do.** Correct owners after the summary you mean to keep, not before
summarising again. After renaming a speaker, choose them again as the owner;
the old name stays in the list until you do.

## A meeting folder is only a name on its meetings

**What you notice.** A folder you made is gone from the sidebar after you move
its last meeting out, or delete it. Typing a folder name that differs from an
existing one only in capital letters or in spacing puts the meeting in the
existing folder.

**Why it happens.** A folder is not stored on its own: it is the name each
meeting carries, so there is nothing to keep once no meeting carries it. Two
spellings of one name would show as two folders and `folder:` would find both
together, so Macalla joins them as you type.

**What to do.** Move a meeting into a new folder name to make the folder again.
There is no empty folder to prepare ahead of time, and a folder cannot be
renamed as a whole yet: move its meetings one by one.

## A deleted meeting waits in the Trash for 30 days

**What you notice.** Deleting a meeting moves it to the Trash, listed at the foot
of the Meetings group in the sidebar once it holds something. Each meeting there
shows how many days it has left. After 30 days it is erased for good, and
choosing **Empty Trash** or **Delete now** erases it at once, with no way back.

**Why it happens.** Macalla keeps a deleted meeting whole for 30 days so a slip
can be undone, and checks for meetings past that when it starts, about once an
hour while it runs, and whenever you open the Trash. A meeting is erased on the
first check after its 30 days are up. A meeting in
the Trash is not searched or listed, and cannot be opened until you restore it.

**What to do.** Press **Restore** to bring a meeting back. A Markdown copy of a
meeting, if one has been saved to a folder, is not removed when the meeting is
deleted or erased: delete that file yourself.

## The Markdown copy of a meeting is only a copy

With "Save meetings as Markdown" on, Macalla writes each meeting to a file in the
folder you chose. The meeting in Macalla's library is the original. Deleting a
meeting leaves its file where it is, edits you make to the body of a file are
replaced the next time that meeting is saved, and properties you add to a
file's frontmatter are kept. A file's name is made when it is first written, from
the date and the title then, and is never changed: rename or move it as you
like, because Macalla finds it again by the `macalla-id` property at the top of
the file. If you take that line out, the next save writes a new file. Each library also writes its own
`macalla-library` line, so a file from another library (a second computer
sharing the folder, or this one after a reset) is never written to, even when
its `macalla-id` is the same number. A file
that has the id but whose properties Macalla cannot read is left alone, and the
card says so.

**Why it happens.** The copy is a one-way export, and a file you may have
edited is never removed or renamed behind your back. A save is written a couple
of seconds after the change that caused it, so a burst of edits makes one write.
Saves go through one background thread, so a folder on a slow or stalled drive
holds up the copy and nothing else. Quitting waits for it for about two seconds
at most; anything not written by then, and any save that failed (the folder was
gone, the drive unplugged, another program had the file open), is kept and tried
again, after a minute or at the next launch, without waiting for another change.
Each save makes a new copy of the file and puts it in place of the old one, so
the file's creation date is reset by every save (its name, its properties you
added and its permissions stay), and Finder tags and colour labels set on
the file are dropped by a save.

**What to do.** Keep the notes you write yourself in My notes, or in properties
and files of your own, and treat the file's body as read-only. The copy is off
until you choose a folder, because Documents often syncs (iCloud Drive's Desktop
and Documents, OneDrive) and a file written there leaves this Mac; the card names
a folder it can tell is synced. To remove a meeting's file, delete it yourself.
