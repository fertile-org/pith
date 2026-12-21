import { mount } from "svelte";
import App from "./App.svelte";
import { installTheme } from "./lib/theme";
import "./app.css";

const cleanupTheme = installTheme();
if (import.meta.hot) import.meta.hot.dispose(cleanupTheme);

const app = mount(App, { target: document.getElementById("app")! });

export default app;
