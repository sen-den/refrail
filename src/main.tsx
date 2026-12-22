import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { linkCases } from "./diff/links";
import { movedCases } from "./diff/moved";
import { gotoCases } from "./goto/match";
import { filesCases } from "./files/tree";
import { csvCases } from "./files/csv";
import { markdownCases } from "./files/mdparse";
import { notebookCases } from "./files/Notebook";
import { sqliteCases } from "./files/SqliteView";
import { themeCases } from "./theme/checks";
import { loadPanes } from "./panes";
import { loadRailLists } from "./railLists";
import { startTheme } from "./theme/store";

// Pure functions' own cases, run from the console of a check build (there is no UI test
// runner): each returns its failures, none when all pass.
(window as unknown as { __refrailChecks: Record<string, () => string[]> }).__refrailChecks = {
  links: linkCases,
  moved: movedCases,
  goto: gotoCases,
  files: filesCases,
  csv: csvCases,
  markdown: markdownCases,
  notebook: notebookCases,
  sqlite: sqliteCases,
  theme: themeCases,
};

// The theme's colors and fonts go on the root element before anything is drawn.
startTheme();

void Promise.all([loadPanes(), loadRailLists()]).then(() =>
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  ),
);
