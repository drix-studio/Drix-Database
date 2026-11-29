import { useEffect, useRef } from "react";
import { EditorState, Compartment, Prec } from "@codemirror/state";
import { EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter, drawSelection, placeholder as ph } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { bracketMatching, HighlightStyle, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { searchKeymap, highlightSelectionMatches } from "@codemirror/search";
import { sql, SQLDialect } from "@codemirror/lang-sql";
import { tags as t } from "@lezer/highlight";
import type { Schema } from "../lib/api";

const DrixDialect = SQLDialect.define({
  keywords:
    "select from where and or not null is in between like ilike as on join left right inner outer cross group by order having limit offset insert into values update set delete create table drop alter add column rename to index unique primary key references foreign check default if exists begin commit rollback transaction explain analyze function returns language immutable stable volatile security definer invoker return policy for using with grant revoke all privileges role user password superuser bypassrls login nologin enable disable row level case when then else end distinct cascade restrict truncate vacuum show tables asc desc nulls first last conflict do nothing excluded returning true false",
  types: "int integer bigint smallint serial bigserial float real double precision decimal numeric text varchar char bool boolean timestamp timestamptz date uuid json jsonb bytes bytea",
  builtin: "now current_timestamp current_date current_user current_user_id gen_random_uuid count sum avg min max string_agg json_agg coalesce nullif greatest least lower upper length substr replace trim round floor ceil abs date_trunc date_part extract json_build_object",
  doubleDollarQuotedStrings: true,
});

const highlight = HighlightStyle.define([
  { tag: t.keyword, color: "var(--violet)", fontWeight: "500" },
  { tag: [t.typeName, t.standard(t.name)], color: "var(--blue)" },
  { tag: [t.string, t.special(t.string)], color: "var(--green)" },
  { tag: [t.number, t.bool, t.null], color: "var(--orange)" },
  { tag: t.comment, color: "var(--text-3)", fontStyle: "italic" },
  { tag: [t.operator, t.punctuation], color: "var(--text-2)" },
  { tag: t.name, color: "var(--text)" },
]);

export interface SqlEditorProps {
  value: string;
  onChange: (v: string) => void;
  onRun?: (sql: string) => void;
  onSave?: () => void;
  schema?: Schema;
  placeholder?: string;
  autoFocus?: boolean;
  minimal?: boolean;
}

function schemaCompletion(schema?: Schema) {
  if (!schema) return {};
  const s: Record<string, string[]> = {};
  for (const tbl of schema.tables) s[tbl.name] = tbl.columns.map((c) => c.name);
  return s;
}

export function SqlEditor({ value, onChange, onRun, onSave, schema, placeholder, autoFocus, minimal }: SqlEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const lang = useRef(new Compartment());
  const cb = useRef({ onChange, onRun, onSave });
  cb.current = { onChange, onRun, onSave };

  useEffect(() => {
    if (!host.current) return;
    const run = (v: EditorView) => {
      const sel = v.state.selection.main;
      const text = sel.empty ? v.state.doc.toString() : v.state.sliceDoc(sel.from, sel.to);
      cb.current.onRun?.(text);
      return true;
    };
    const state = EditorState.create({
      doc: value,
      extensions: [
        minimal ? [] : [lineNumbers(), highlightActiveLineGutter(), highlightActiveLine()],
        history(),
        drawSelection(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        highlightSelectionMatches(),
        autocompletion({ icons: false }),
        syntaxHighlighting(highlight),
        lang.current.of(sql({ dialect: DrixDialect, schema: schemaCompletion(schema), upperCaseKeywords: true })),
        Prec.highest(
          keymap.of([
            { key: "Mod-Enter", run },
            {
              key: "Mod-s",
              run: () => {
                cb.current.onSave?.();
                return true;
              },
            },
          ]),
        ),
        keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...searchKeymap, ...historyKeymap, ...completionKeymap, indentWithTab]),
        EditorView.lineWrapping,
        placeholder ? ph(placeholder) : [],
        EditorView.updateListener.of((u) => {
          if (u.docChanged) cb.current.onChange(u.state.doc.toString());
        }),
        EditorView.theme({ "&": { height: "100%" }, ".cm-content": { padding: "10px 0" }, ".cm-line": { padding: "0 14px" } }),
      ],
    });
    const v = new EditorView({ state, parent: host.current });
    view.current = v;
    if (autoFocus) v.focus();
    return () => v.destroy();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // external value changes (switching tabs, loading history)
  useEffect(() => {
    const v = view.current;
    if (v && v.state.doc.toString() !== value) {
      v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: value } });
    }
  }, [value]);

  useEffect(() => {
    view.current?.dispatch({
      effects: lang.current.reconfigure(sql({ dialect: DrixDialect, schema: schemaCompletion(schema), upperCaseKeywords: true })),
    });
  }, [schema]);

  return <div ref={host} className="editor-host" style={{ flex: 1 }} />;
}
