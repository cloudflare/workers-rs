// The callee's own bindings: its Durable Object, typed by the methods
// `Tally` serves.
interface Env {
  readonly TALLY: DurableObjectNamespace<TallyStub>;
}

interface TallyStub {
  add(by: number): Promise<number>;
}

// `ctx.exports`: this Worker's own entrypoints, as loopback bindings.
interface Exports {
  readonly Greeter: GreeterSelf;
}

interface GreeterSelf {
  greet(name: string): Promise<string>;
}
