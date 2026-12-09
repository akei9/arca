import '@fontsource-variable/bricolage-grotesque/opsz.css';
import '@fontsource-variable/funnel-sans';
import '@fontsource-variable/jetbrains-mono';
import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';

const app = mount(App, {
  target: document.getElementById('app') as HTMLElement,
});

export default app;
