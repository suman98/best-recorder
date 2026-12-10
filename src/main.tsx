import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./index.css";
import { initTheme } from "./lib/theme";

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);

// The laser pointer overlay window loads the same page; it must not start the studio.
const isLaserOverlay = (() => {
  try {
    return getCurrentWindow().label === "laser";
  } catch {
    return new URLSearchParams(window.location.search).get("overlay") === "laser"; // browser preview
  }
})();
if (isLaserOverlay) {
  document.documentElement.classList.add("overlay");
  import("./components/LaserOverlay").then(({ LaserOverlay }) => root.render(<LaserOverlay />));
} else {
  initTheme();
  import("./App").then(({ default: App }) =>
    root.render(
      <React.StrictMode>
        <App />
      </React.StrictMode>,
    ),
  );
}
