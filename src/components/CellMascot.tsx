import "./CellMascot.css";
export type CellState = "idle" | "thinking" | "talking" | "sleep";
export default function CellMascot({ state = "idle" }: { state?: CellState }) {
 return (<svg className="cell-mascot" data-state={state} viewBox="0 0 100 78" fill="none" aria-hidden="true" focusable="false">
	<g className="body">
		{/* control gate + word-line contact */}
		<rect className="pad" x="42" y="0" width="16" height="3.5" rx="1" />
		<rect className="gate" x="14" y="2.5" width="72" height="14" rx="3" />
		<path className="label-line" d="M21 9.5h22M21 13h13" />
		<circle className="led" cx="78" cy="9.5" r="2.6" />

		{/* blocking oxide */}
		<rect className="oxide" x="14" y="16.5" width="72" height="2.6" />

		{/* floating gate: the face */}
		<rect className="fg" x="14" y="19.1" width="72" height="34" rx="4" />
		<g className="charges">
			<circle className="charge c1" cx="21" cy="26" r="1.7" />
			<circle className="charge c2" cx="79" cy="26" r="1.7" />
			<circle className="charge c3" cx="22" cy="46" r="1.7" />
			<circle className="charge c4" cx="78" cy="46" r="1.7" />
		</g>

		<g className="eye">
			<circle className="eye-white" cx="36" cy="34" r="8.2" />
			<g className="pupil"><circle className="pupil-dot" cx="36" cy="34" r="4" /><circle className="glint" cx="34.6" cy="32.6" r="1.2" /></g>
			<rect className="lid" x="26" y="25" width="20" height="18" />
		</g>
		<g className="eye">
			<circle className="eye-white" cx="64" cy="34" r="8.2" />
			<g className="pupil"><circle className="pupil-dot" cx="64" cy="34" r="4" /><circle className="glint" cx="62.6" cy="32.6" r="1.2" /></g>
			<rect className="lid" x="54" y="25" width="20" height="18" />
		</g>
		<path className="mouth" d="M43 46.5q7 4.5 14 0" />

		{/* tunnel oxide */}
		<rect className="tunnel" x="14" y="53.1" width="72" height="2.6" />

		{/* substrate, source/drain wells, channel */}
		<rect className="substrate" x="6" y="55.7" width="88" height="17" rx="3.5" />
		<rect className="well" x="6" y="55.7" width="24" height="12.5" rx="3" />
		<rect className="well" x="70" y="55.7" width="24" height="12.5" rx="3" />
		<path className="channel" d="M34 61.5h32" />
	</g>
	<g className="terminals">
		<rect x="12" y="72" width="12" height="6" rx="1.2" />
		<rect x="76" y="72" width="12" height="6" rx="1.2" />
	</g>
</svg>);
}
