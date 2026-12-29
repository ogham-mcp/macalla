// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import {
  about,
  licenses,
  launchAtLogin,
  openLink,
  launchAtLoginSet,
  markdownCopy,
  markdownCopyChoose,
  markdownCopySet,
  markdownCopyTranscriptSet,
  markdownCopyUseSuggested,
  meetingKeepAudio,
  meetingKeepAudioSet,
  type KeepAudio,
  type LaunchAtLogin,
  type MarkdownCopy,
  type About,
  type LicenseFamily,
} from "../commands";

/**
 * How Macalla starts: for now only whether it opens at login. The system
 * keeps that record, so the card reads it back after every change rather
 * than trusting the switch.
 */
export function GeneralCard() {
  const [view, setView] = useState<LaunchAtLogin | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    launchAtLogin()
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  const change = (on: boolean) => {
    setError(null);
    launchAtLoginSet(on)
      .catch((e: unknown) => setError(String(e)))
      .finally(refresh);
  };

  if (!view) return null;
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      <label className="setting-row">
        <input type="checkbox" checked={view.on} onChange={(e) => change(e.target.checked)} />
        <span>{view.label}</span>
      </label>
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/**
 * Whether a live meeting's recording is kept after its text is ready. Off
 * until the person turns it on; while it is on, the card says what turning
 * it off does. Read back after every change, as the login card is.
 */
export function KeepAudioCard() {
  const [view, setView] = useState<KeepAudio | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    meetingKeepAudio()
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  const change = (on: boolean) => {
    setError(null);
    meetingKeepAudioSet(on)
      .catch((e: unknown) => setError(String(e)))
      .finally(refresh);
  };

  if (!view) return null;
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      <label className="setting-row">
        <input type="checkbox" checked={view.on} onChange={(e) => change(e.target.checked)} />
        <span>{view.label}</span>
      </label>
      {view.on && <p className="card-meta">{view.off_note}</p>}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/**
 * "Save meetings as Markdown": off until a folder is chosen and the switch
 * is on. Turning it on with no folder asks for one first. The card reads
 * everything back after each change, as the login card does.
 */
export function MarkdownCopyCard() {
  const [view, setView] = useState<MarkdownCopy | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    markdownCopy()
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  const run = (change: () => Promise<unknown>) => {
    setError(null);
    change()
      .catch((e: unknown) => setError(String(e)))
      .finally(refresh);
  };

  const switchOn = (on: boolean) =>
    run(async () => {
      if (on && !view?.folder) {
        // The folder comes first; cancelling leaves the copy off.
        const chosen = await markdownCopyChoose();
        if (chosen) await markdownCopySet(true);
        return;
      }
      await markdownCopySet(on);
    });

  if (!view) return null;
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      <label className="setting-row">
        <input type="checkbox" checked={view.on} onChange={(e) => switchOn(e.target.checked)} />
        <span>{view.on_label}</span>
      </label>
      <p className="card-meta">{view.folder_line}</p>
      <div className="button-row">
        <button type="button" className="button" onClick={() => run(markdownCopyChoose)}>
          {view.choose}
        </button>
        {view.use_suggested && (
          <button type="button" className="button" onClick={() => run(markdownCopyUseSuggested)}>
            {view.use_suggested}
          </button>
        )}
      </div>
      {view.warning && <p className="card-meta">{view.warning}</p>}
      {view.synced && <p className="card-meta">{view.synced}</p>}
      <label className="setting-row">
        <input
          type="checkbox"
          checked={view.transcript}
          onChange={(e) => run(() => markdownCopyTranscriptSet(e.target.checked))}
        />
        <span>{view.transcript_label}</span>
      </label>
      {view.failure && <p className="card-error">{view.failure}</p>}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

export function AboutView({ onOpenLicences }: { onOpenLicences: () => void }) {
  const [info, setInfo] = useState<About | null>(null);
  const [linkError, setLinkError] = useState<string | null>(null);

  useEffect(() => {
    about()
      .then(setInfo)
      .catch(() => setInfo(null));
  }, []);

  return (
    <main className="cards">
      <section className="card">
        <h2>Macalla</h2>
        <p>{info ? `Version ${info.version} (${info.commit}). ${info.licence} licence.` : "Loading…"}</p>
        <p>Local-first dictation. Nothing leaves this machine unless you turn it on.</p>
        {info?.links.map((link) => (
          <p key={link.id}>
            <button
              type="button"
              className="link"
              onClick={() => {
                setLinkError(null);
                openLink(link.id).catch((e: unknown) => setLinkError(String(e)));
              }}
            >
              {link.label}
            </button>{" "}
            <span className="card-meta">{link.url}</span>
          </p>
        ))}
        {linkError && <p className="card-error">{linkError}</p>}
      </section>
      {info && info.attributions.length > 0 && (
        <section className="card">
          <h2>Models</h2>
          <ul className="attributions">
            {info.attributions.map((a) => (
              <li key={a.name}>
                <span className="item-name">{a.name}</span>{" "}
                <span className="item-status">{a.licence}</span>
                <p className="card-meta">{a.notice}</p>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section className="card">
        <h2>Open-source software</h2>
        <p>The open-source libraries Macalla is built on, and their licences.</p>
        <p>
          Parakeet and the other downloadable speech models run on
          transcribe.cpp (MIT).
        </p>
        <button type="button" className="button" onClick={onOpenLicences}>
          View licences
        </button>
      </section>
    </main>
  );
}

export function LicensesView({ onBack }: { onBack: () => void }) {
  const [families, setFamilies] = useState<LicenseFamily[] | null>(null);

  useEffect(() => {
    licenses()
      .then(setFamilies)
      .catch(() => setFamilies([]));
  }, []);

  const crateCount = families
    ? families.reduce((n, f) => n + f.crates.length, 0)
    : 0;

  return (
    <main className="cards">
      <button type="button" className="button" onClick={onBack}>
        Back
      </button>
      <section className="card">
        <h2>Open-source software</h2>
        <p>
          Macalla is MIT-licensed and built on the open-source libraries below,
          grouped by licence. Model licences are on the About screen.
        </p>
        {families && (
          <p className="card-meta">
            {families.length} licences · {crateCount} libraries
          </p>
        )}
      </section>
      {!families && <p>Loading…</p>}
      {families?.map((fam) => (
        <section className="card" key={fam.spdx}>
          <h2>
            {fam.name} <span className="item-status">{fam.spdx}</span>
          </h2>
          <ul className="attributions">
            {fam.crates.map((c) => (
              <li key={`${c.name} ${c.version}`}>
                <span className="item-name">
                  {c.name} {c.version}
                </span>
                {c.copyright.map((line) => (
                  <p className="card-meta" key={line}>
                    {line}
                  </p>
                ))}
                {c.repository && <p className="card-meta">{c.repository}</p>}
              </li>
            ))}
          </ul>
          <details>
            <summary>Licence text</summary>
            <pre className="licence-text">{fam.text}</pre>
          </details>
        </section>
      ))}
    </main>
  );
}
