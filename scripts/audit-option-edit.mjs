import fs from 'node:fs';
const edit=(path, pairs)=> { let s=fs.readFileSync(path,'utf8'); for(const [a,b] of pairs)s=s.replaceAll(a,b); fs.writeFileSync(path,s); };
edit('src-tauri/src/bench.rs', [
 ['pub slowest_pct: f64,','pub slowest_pct: Option<f64>,'], ['pub pass_slowest_pct: Vec<f64>,','pub pass_slowest_pct: Vec<Option<f64>>,'],
 ['let mut slowest = 100.0;', 'let mut slowest = None;'], ['slowest = m / avg * 100.0;', 'slowest = Some(m / avg * 100.0);'],
 ['let slowest: Vec<f64> = runs.iter().map(|r| r.slowest_pct).collect();','let slowest: Vec<Option<f64>> = runs.iter().map(|r| r.slowest_pct).collect();'],
 ['.any(|p| *p < 70.0)', '.any(|p| p.is_some_and(|v| v < 70.0))'], ['r.slowest_pct < 70.0', 'r.slowest_pct.is_some_and(|v| v < 70.0)'],
 ['TestResult { slowest_pct: slowest,', 'TestResult { slowest_pct: Some(slowest),'],
 ['r.pass_slowest_pct, vec![95.0, 96.0]', 'r.pass_slowest_pct, vec![Some(95.0), Some(96.0)]'], ['r.pass_slowest_pct, vec![100.0]', 'r.pass_slowest_pct, vec![Some(100.0)]'], ['stalled_first.slowest_pct, 95.0', 'stalled_first.slowest_pct, Some(95.0)']
]);
edit('src/types.ts', [['slowest_pct: number;', 'slowest_pct: number | null;'],['pass_slowest_pct?: number[];', 'pass_slowest_pct?: (number | null)[];']]);
edit('src/components/BenchRunner.tsx', [['{r.retested && <small>', '{r.retested && r.slowest_pct != null && <small>']]);
edit('src-tauri/src/bench.rs', [['slow={:.0}%', 'slow={:?}%'], ['.map(|p| p.round())', '.map(|p| p.map(f64::round))']]);
