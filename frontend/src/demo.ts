import { FakeTransport } from './fake-transport.ts';
import { showStartupError, start } from './main.ts';

void start(new FakeTransport()).catch(showStartupError);
