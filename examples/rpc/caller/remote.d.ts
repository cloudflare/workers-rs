// What the caller knows of the callee: the interfaces its `Greeter`
// entrypoint and its `Tally` Durable Object serve over RPC, written by hand.
// Every method returns a promise, since every RPC call is asynchronous.
interface Env {
  readonly GREETER: GreeterStub;
  readonly TALLY: DurableObjectNamespace<TallyStub>;
  // The callee's default export.
  readonly CALLEE: Fetcher;
}

interface GreeterStub {
  greet(name: string): Promise<string>;
  add(a: number, b: number): Promise<number>;
  factorial(n: number): Promise<bigint>;
  fail(message: string): Promise<void>;
  failRust(message: string): Promise<void>;
  describe(order: Order): Promise<Summary>;
  counter(start: number): Promise<CounterStub>;
  later(at: Date): Promise<Date>;
  reverse(bytes: Uint8Array): Promise<Uint8Array>;
  letters(word: string): Promise<Map<string, number>>;
  countdown(from: number): Promise<ReadableStream>;
  sum(stream: ReadableStream): Promise<number>;
  apply(f: (x: number) => number, x: number): Promise<number>;
  tally(name: string, by: number): Promise<number>;
  bump(counter: RpcTarget, by: number): Promise<number>;
}

interface Order {
  item: string;
  tags: string[];
}

interface Summary {
  item: string;
  count: number;
}

interface CounterStub {
  increment(by: number): Promise<number>;
  readonly value: Promise<number>;
  [Symbol.dispose](): void;
}

interface TallyStub {
  add(by: number): Promise<number>;
}
