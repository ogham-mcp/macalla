// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import {
  dictionaryAdd,
  dictionaryExport,
  dictionaryImport,
  dictionaryRemove,
  dictionaryTerms,
  dictionaryUpdate,
  revealPath,
  type TermView,
} from "../commands";
import { TermForm } from "../TermForm";

export function DictionaryView() {
  const [terms, setTerms] = useState<TermView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [exported, setExported] = useState<string | null>(null);
  const fileInput = useRef<HTMLInputElement | null>(null);

  const refresh = () => {
    dictionaryTerms()
      .then((list) => {
        setTerms(list);
        setError(null);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  const add = (written: string, spoken: string[]) =>
    dictionaryAdd(written, spoken).then((created) => {
      setNotice(created ? `Added ${written}.` : `Updated ${written}.`);
      refresh();
    });

  const update = (previous: string) => (written: string, spoken: string[]) =>
    dictionaryUpdate(previous, written, spoken).then(() => {
      setEditing(null);
      setNotice(null);
      refresh();
    });

  const remove = (written: string) => {
    dictionaryRemove(written)
      .then(() => {
        setNotice(`Deleted ${written}.`);
        refresh();
      })
      .catch((e: unknown) => setError(String(e)));
  };

  const importFile = (file: File | undefined) => {
    if (!file) {
      return;
    }
    file
      .text()
      .then((json) => dictionaryImport(json))
      .then((changed) => {
        setNotice(
          changed === 0
            ? "Nothing new in that file."
            : `${changed} ${changed === 1 ? "term" : "terms"} added or updated from ${file.name}.`,
        );
        refresh();
      })
      .catch((e: unknown) => setError(String(e)));
    if (fileInput.current) {
      fileInput.current.value = "";
    }
  };

  const exportFile = () => {
    dictionaryExport()
      .then((path) => {
        setExported(path);
        setNotice(null);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  return (
    <main className="cards">
      {/* The page's title and its description are the shell's. */}
      {(error || notice || (terms && terms.length === 0)) && (
        <section className="card">
          {error && <p className="card-error">{error}</p>}
          {notice && <p className="card-meta">{notice}</p>}
          {terms && terms.length === 0 && <p className="card-meta">No terms yet.</p>}
        </section>
      )}
      <section className="card">
        <h2>Add a term</h2>
        <TermForm initial={{ written: "", spoken: [] }} submit="Add" onSubmit={add} />
      </section>
      {terms &&
        terms.map((term) =>
          editing === term.written ? (
            <section className="card" key={term.written}>
              <TermForm
                initial={term}
                submit="Save"
                onSubmit={update(term.written)}
                onCancel={() => setEditing(null)}
              />
            </section>
          ) : (
            <section className="card term" key={term.written}>
              <div className="term-body">
                <span className="term-written">{term.written}</span>
                <p className="term-spoken">
                  {term.spoken.length > 0
                    ? `Heard as ${term.spoken.join(", ")}`
                    : "Heard as itself, near enough"}
                </p>
              </div>
              <span className="row-actions">
                <button type="button" className="button" onClick={() => setEditing(term.written)}>
                  Edit
                </button>
                <button type="button" className="button" onClick={() => remove(term.written)}>
                  Delete
                </button>
              </span>
            </section>
          ),
        )}
      <section className="card">
        <h2>Share</h2>
        <p>
          Carry the list to another machine, or share it with a team. Import a JSON export, a
          plain list of words, or a CSV or TSV file with two columns: how it sounds, then how to
          write it. Importing only adds terms. Exports are JSON.
        </p>
        <div className="button-row">
          <button type="button" className="button" onClick={() => fileInput.current?.click()}>
            Import…
          </button>
          <button type="button" className="button" onClick={exportFile}>
            Export to Downloads
          </button>
          <input
            ref={fileInput}
            type="file"
            accept=".json,.txt,.csv,.tsv,application/json,text/plain,text/csv,text/tab-separated-values"
            hidden
            onChange={(e) => importFile(e.target.files?.[0])}
          />
        </div>
        {exported && (
          <p className="card-meta">
            Saved {exported.split("/").pop()} to Downloads.{" "}
            <button type="button" className="link" onClick={() => revealPath(exported).catch(() => undefined)}>
              Show in Finder
            </button>
          </p>
        )}
      </section>
    </main>
  );
}
