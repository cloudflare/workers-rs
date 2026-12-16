// The entry of the emscripten bundle. emcc's module initializes itself on
// import and exports the handlers as `_default`, beside the classes.
export * from "./index_bg.js";
export { _default as default } from "./index_bg.js";
