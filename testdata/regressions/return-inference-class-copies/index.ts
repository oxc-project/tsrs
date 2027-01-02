// `plugin` returns an `App` from its own copy of "kit". Its return type names none of its type parameters, so
// inferring from the contextual type `AnyApp | Promise<AnyApp>` cannot add a candidate, but tsgo walks both copies of
// `App` member by member (383,600 inferFromTypes steps, 1.1M instantiations) and reports only the TS2345. In --fast
// the walk stops after 100,000 steps and the call also reports TS2589.
import { App } from "kit";
import { plugin } from "plugin";

new App().use(plugin());
