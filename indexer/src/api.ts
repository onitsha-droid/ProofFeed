/**
 * api.ts
 *
 * ProofFeed Indexer — REST API server.
 *
 * Exposes computed creator metrics and retention data that the creator
 * and brand dashboards consume.  All data is derived from on-chain events
 * and stored in the PostgreSQL tables populated by the indexer loop.
 *
 * Endpoints:
 *   GET /health
 *   GET /api/creators/:address/metrics
 *   GET /api/creators/:address/retention
 */

import express, { Request, Response, NextFunction } from 'express';
import cors from 'cors';
import { Pool } from 'pg';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

interface CreatorMetricsRow {
  creator_address: string;
  active_subscribers: string; // pg returns numeric columns as strings
  lifetime_revenue_stroops: string;
  churn_events: string;
  entropy_score: string;
  unique_payers: string;
  top_payer_share: string;
  trust_tier: string;
  last_computed_at: string;
}

interface CohortRetentionRow {
  creator_address: string;
  cohort_month: string;
  months_since_join: string;
  cohort_size: string;
  retained_count: string;
  retention_rate: string;
}

interface CreatorReputationRow {
  creator_address: string;
  staked_amount_stroops: string;
  open_disputes: string;
  total_disputes: string;
  upheld_disputes: string;
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

/**
 * Renders a shields.io-style live SVG verification badge for GitHub READMEs,
 * Notion, Substack, and personal sites.
 */
export function renderBadgeSvg(opts: {
  activeSubscribers: number;
  trustTier: string;
  eligibleForEscrow: boolean;
}): string {
  const label = 'ProofFeed';
  const tierColor: Record<string, string> = {
    high: '#16a34a',
    medium: '#d97706',
    low: '#dc2626',
    insufficient_data: '#64748b',
  };
  const color = opts.eligibleForEscrow
    ? tierColor[opts.trustTier] ?? '#64748b'
    : '#dc2626';
  const tierText =
    opts.trustTier === 'insufficient_data'
      ? 'new'
      : opts.trustTier.toUpperCase();
  const value = opts.eligibleForEscrow
    ? `${opts.activeSubscribers} active · ${tierText}`
    : 'SLASHED';

  const leftW = 74;
  const rightW = Math.max(96, value.length * 7 + 18);
  const totalW = leftW + rightW;

  return `<svg xmlns="http://www.w3.org/2000/svg" width="${totalW}" height="20" role="img" aria-label="${escapeXml(label)}: ${escapeXml(value)}">
  <linearGradient id="s" x2="0" y2="100%">
    <stop offset="0" stop-color="#bbb" stop-opacity=".1"/>
    <stop offset="1" stop-opacity=".1"/>
  </linearGradient>
  <clipPath id="r"><rect width="${totalW}" height="20" rx="3" fill="#fff"/></clipPath>
  <g clip-path="url(#r)">
    <rect width="${leftW}" height="20" fill="#1e293b"/>
    <rect x="${leftW}" width="${rightW}" height="20" fill="${color}"/>
    <rect width="${totalW}" height="20" fill="url(#s)"/>
  </g>
  <g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" text-rendering="geometricPrecision" font-size="11">
    <text x="${leftW / 2}" y="14">${escapeXml(label)}</text>
    <text x="${leftW + rightW / 2}" y="14">${escapeXml(value)}</text>
  </g>
</svg>`;
}

// ---------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------

function makeRouter(pool: Pool): express.Router {
  const router = express.Router();

  // ---- Health check -------------------------------------------------------
  router.get('/health', (_req: Request, res: Response) => {
    res.json({ ok: true });
  });

  // ---- Creator metrics ----------------------------------------------------
  //
  // Returns aggregated metrics for a single creator address.
  // The creator_metrics table is upserted by metrics.ts whenever new events
  // arrive, so this is always a fast point-lookup.
  //
  router.get(
    '/api/creators/:address/metrics',
    async (req: Request, res: Response, next: NextFunction) => {
      const { address } = req.params;

      try {
        const result = await pool.query<CreatorMetricsRow>(
          `SELECT
             creator_address,
             active_subscribers,
             lifetime_revenue_stroops,
             churn_events,
             entropy_score,
             unique_payers,
             top_payer_share,
             trust_tier,
             last_computed_at
           FROM creator_metrics
           WHERE creator_address = $1`,
          [address]
        );

        if (result.rows.length === 0) {
          return res.json({
            activeSubscribers: 0,
            lifetimeRevenueStroops: '0',
            churnEvents: 0,
            entropyScore: null,
            uniquePayers: 0,
            topPayerShare: 0,
            trustTier: 'insufficient_data',
          });
        }

        const row = result.rows[0];
        return res.json({
          activeSubscribers: Number(row.active_subscribers),
          lifetimeRevenueStroops: row.lifetime_revenue_stroops,
          churnEvents: Number(row.churn_events),
          entropyScore:
            row.entropy_score != null ? Number(row.entropy_score) : null,
          uniquePayers: Number(row.unique_payers ?? 0),
          topPayerShare: Number(row.top_payer_share ?? 0),
          trustTier: row.trust_tier ?? 'insufficient_data',
        });
      } catch (err) {
        return next(err);
      }
    }
  );

  // ---- Cohort retention curve ---------------------------------------------
  //
  // Returns the full retention matrix for a creator: one row per
  // (cohort_month × months_since_join) pair.  The brand and creator
  // dashboards plot this as a retention curve.
  //
  router.get(
    '/api/creators/:address/retention',
    async (req: Request, res: Response, next: NextFunction) => {
      const { address } = req.params;

      try {
        const result = await pool.query<CohortRetentionRow>(
          `SELECT
             cohort_month,
             months_since_join,
             cohort_size,
             retained_count,
             retention_rate
           FROM cohort_retention
           WHERE creator_address = $1
           ORDER BY cohort_month ASC, months_since_join ASC`,
          [address]
        );

        const rows = result.rows.map((row) => ({
          cohortMonth: row.cohort_month,            // ISO date string YYYY-MM-DD
          monthsSinceJoin: Number(row.months_since_join),
          retentionRate: Number(row.retention_rate), // 0.0 – 1.0
          cohortSize: Number(row.cohort_size),
        }));

        return res.json(rows);
      } catch (err) {
        return next(err);
      }
    }
  );

  // ---- Creator reputation (stake + disputes) ------------------------------
  router.get(
    '/api/creators/:address/reputation',
    async (req: Request, res: Response, next: NextFunction) => {
      const { address } = req.params;

      try {
        const result = await pool.query<CreatorReputationRow>(
          `SELECT
             creator_address,
             staked_amount_stroops,
             open_disputes,
             total_disputes,
             upheld_disputes
           FROM creator_reputation
           WHERE creator_address = $1`,
          [address]
        );

        if (result.rows.length === 0) {
          return res.json({
            stakedAmountStroops: '0',
            openDisputes: 0,
            totalDisputes: 0,
            upheldDisputes: 0,
          });
        }

        const row = result.rows[0];
        return res.json({
          stakedAmountStroops: row.staked_amount_stroops,
          openDisputes: Number(row.open_disputes),
          totalDisputes: Number(row.total_disputes),
          upheldDisputes: Number(row.upheld_disputes),
        });
      } catch (err) {
        return next(err);
      }
    }
  );

  // ---- Combined verifiable creator receipt --------------------------------
  //
  // Single ecosystem-friendly endpoint combining audience metrics, sybil
  // trust tier, and ReputationStake standing for badges, agencies, and
  // downstream Stellar apps.
  router.get(
    '/api/creators/:address/verify',
    async (req: Request, res: Response, next: NextFunction) => {
      const { address } = req.params;

      try {
        const [metricsResult, repResult] = await Promise.all([
          pool.query<CreatorMetricsRow>(
            `SELECT
               creator_address,
               active_subscribers,
               lifetime_revenue_stroops,
               churn_events,
               entropy_score,
               unique_payers,
               top_payer_share,
               trust_tier,
               last_computed_at
             FROM creator_metrics
             WHERE creator_address = $1`,
            [address]
          ),
          pool.query<CreatorReputationRow>(
            `SELECT
               creator_address,
               staked_amount_stroops,
               open_disputes,
               total_disputes,
               upheld_disputes
             FROM creator_reputation
             WHERE creator_address = $1`,
            [address]
          ),
        ]);

        const m = metricsResult.rows[0];
        const r = repResult.rows[0];
        const upheldDisputes = r ? Number(r.upheld_disputes) : 0;
        const trustTier = m?.trust_tier ?? 'insufficient_data';

        return res.json({
          creatorAddress: address,
          verifiedAt: new Date().toISOString(),
          eligibleForEscrow: upheldDisputes === 0,
          metrics: m
            ? {
                activeSubscribers: Number(m.active_subscribers),
                lifetimeRevenueStroops: m.lifetime_revenue_stroops,
                churnEvents: Number(m.churn_events),
                entropyScore:
                  m.entropy_score != null ? Number(m.entropy_score) : null,
                uniquePayers: Number(m.unique_payers ?? 0),
                topPayerShare: Number(m.top_payer_share ?? 0),
                trustTier,
              }
            : {
                activeSubscribers: 0,
                lifetimeRevenueStroops: '0',
                churnEvents: 0,
                entropyScore: null,
                uniquePayers: 0,
                topPayerShare: 0,
                trustTier: 'insufficient_data',
              },
          reputation: r
            ? {
                stakedAmountStroops: r.staked_amount_stroops,
                openDisputes: Number(r.open_disputes),
                totalDisputes: Number(r.total_disputes),
                upheldDisputes,
              }
            : {
                stakedAmountStroops: '0',
                openDisputes: 0,
                totalDisputes: 0,
                upheldDisputes: 0,
              },
        });
      } catch (err) {
        return next(err);
      }
    }
  );

  // ---- Live SVG verification badge ----------------------------------------
  //
  // Drop-in badge for READMEs, portfolios, and media kits:
  //   <img src="https://<indexer>/api/creators/<G...>/badge.svg" alt="ProofFeed" />
  router.get(
    '/api/creators/:address/badge.svg',
    async (req: Request, res: Response, next: NextFunction) => {
      const { address } = req.params;

      try {
        const [metricsResult, repResult] = await Promise.all([
          pool.query<CreatorMetricsRow>(
            `SELECT active_subscribers, trust_tier FROM creator_metrics WHERE creator_address = $1`,
            [address]
          ),
          pool.query<CreatorReputationRow>(
            `SELECT upheld_disputes FROM creator_reputation WHERE creator_address = $1`,
            [address]
          ),
        ]);

        const m = metricsResult.rows[0];
        const r = repResult.rows[0];
        const svg = renderBadgeSvg({
          activeSubscribers: m ? Number(m.active_subscribers) : 0,
          trustTier: m?.trust_tier ?? 'insufficient_data',
          eligibleForEscrow: r ? Number(r.upheld_disputes) === 0 : true,
        });

        res.setHeader('Content-Type', 'image/svg+xml; charset=utf-8');
        res.setHeader('Cache-Control', 'public, max-age=60');
        return res.send(svg);
      } catch (err) {
        return next(err);
      }
    }
  );

  // ---- Drop-in embeddable JS widget ---------------------------------------
  //
  // Usage:
  //   <div data-prooffeed-creator="G..."></div>
  //   <script src="https://<indexer>/api/creators/G.../embed.js" async></script>
  router.get(
    '/api/creators/:address/embed.js',
    (req: Request, res: Response) => {
      const address = req.params.address.replace(/[^A-Z0-9]/g, '');
      const baseUrl = `${req.protocol}://${req.get('host')}`;
      const script = `(function(){
  var addr=${JSON.stringify(address)};
  var api=${JSON.stringify(baseUrl)}+"/api/creators/"+addr+"/verify";
  var targets=document.querySelectorAll('[data-prooffeed-creator="'+addr+'"]');
  if(!targets.length){return;}
  fetch(api).then(function(r){return r.json();}).then(function(d){
    var m=d.metrics||{};
    var ok=d.eligibleForEscrow!==false;
    var usdc=(Number(m.lifetimeRevenueStroops||"0")/1e7).toFixed(2);
    var html='<div style="font-family:system-ui,sans-serif;border:1px solid #334155;border-radius:8px;padding:12px 16px;background:#0f172a;color:#f8fafc;max-width:320px;">'
      +'<div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;">'
      +'<strong style="font-size:13px;">ProofFeed Verified</strong>'
      +'<span style="font-size:11px;padding:2px 6px;border-radius:999px;background:'+(ok?'#16a34a':'#dc2626')+';">'+(ok?String(m.trustTier||'new').toUpperCase():'SLASHED')+'</span>'
      +'</div>'
      +'<div style="font-size:12px;color:#cbd5e1;">Active subs: <strong>'+(m.activeSubscribers||0)+'</strong> &middot; Revenue: <strong>$'+usdc+'</strong></div>'
      +'<div style="font-size:10px;color:#64748b;margin-top:6px;">Verified on Stellar ledger</div>'
      +'</div>';
    targets.forEach(function(el){el.innerHTML=html;});
  }).catch(function(){});
})();`;

      res.setHeader('Content-Type', 'application/javascript; charset=utf-8');
      res.setHeader('Cache-Control', 'public, max-age=60');
      return res.send(script);
    }
  );

  return router;
}

// ---------------------------------------------------------------------------
// Server bootstrap
// ---------------------------------------------------------------------------

/**
 * Start the Express API server.
 *
 * @param pool  A connected pg Pool shared with the indexer listener.
 * @param port  TCP port to listen on (default: 3001).
 * @returns     The running http.Server (useful for graceful shutdown).
 */
export function startApi(pool: Pool, port = 3001): ReturnType<typeof express['prototype']['listen']> {
  const app = express();

  // Allow all origins in dev; in production, tighten this to your dashboard
  // domains via the CORS_ORIGIN env var.
  const corsOrigin = process.env.CORS_ORIGIN ?? '*';
  app.use(cors({ origin: corsOrigin }));

  app.use(express.json());

  // Mount all routes
  app.use('/', makeRouter(pool));

  // Generic error handler — must have 4 parameters for Express to recognise
  // it as an error handler.
  // eslint-disable-next-line @typescript-eslint/no-unused-vars
  app.use((err: unknown, _req: Request, res: Response, _next: NextFunction) => {
    console.error('[api] Unhandled error:', err);
    res.status(500).json({ error: 'Internal server error' });
  });

  const server = app.listen(port, () => {
    console.log(`[api] REST API listening on http://localhost:${port}`);
  });

  return server;
}
