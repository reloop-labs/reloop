export {
	type Catalogue,
	isDisposableMxHost,
	isDisposableMxIp,
	isFreeProvider,
	isRoleLocalPart,
	loadCatalogue,
	matchDisposable,
	resetCatalogue,
	warmCatalogue,
} from "./catalogue.js";
export { evaluate } from "./evaluate.js";
export { parseInput, stripPlusTag } from "./normalize.js";
export { validateDomain, validateLocalPart } from "./syntax.js";
export type {
	DisposableMatch,
	EvaluationResult,
	InputKind,
	SignalStatus,
	SyntaxFailure,
	Verdict,
} from "./types.js";
