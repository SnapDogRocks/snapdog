const express = require('express');
const http = require('http');
const WebSocket = require('ws');
const path = require('path');
const fs = require('fs');
const rateLimit = require('express-rate-limit');

const app = express();
const server = http.createServer(app);
const wss = new WebSocket.Server({ noServer: true });

// Trust first proxy for correct client IP detection under Render/Cloudflare
app.set('trust proxy', 1);

// The public demo limits API requests per address (the real server has no limit). Static
// files do not count, and the limit leaves room for normal use: one EQ drag sends a request
// per pointer move.
const limiter = rateLimit({
  windowMs: 60 * 1000,
  limit: 1200,
  standardHeaders: 'draft-7',
  legacyHeaders: false,
  message: { error: 'too_many_requests', message: 'Too many requests, please try again later.' },
});

// Serve Next.js static files from 'public' directory
app.use(express.static(path.join(__dirname, 'public')));
app.use('/api', limiter);

app.use(express.json({ strict: false }));

// Errors carry the real server's ErrorBody, `{ error, message }`. Handlers write
// `{ error: '<explanation>' }`; this turns it into the class of the status and the message.
const ERROR_CLASSES = {
  400: 'bad_request',
  403: 'read_only',
  404: 'not_found',
  409: 'conflict',
  422: 'unprocessable',
  502: 'bad_gateway',
  503: 'service_unavailable',
};
app.use((req, res, next) => {
  const json = res.json.bind(res);
  res.json = (body) => {
    if (res.statusCode >= 400 && body && typeof body.error === 'string' && body.message === undefined) {
      return json({ error: ERROR_CLASSES[res.statusCode] ?? 'internal_error', message: body.error });
    }
    return json(body);
  };
  next();
});

// ── Mock Unsplash Images for Cover Art ────────────────────────
// Using specific, aesthetic Unsplash images for our playlists and radio stations
const COVERS = {
  lofi: 'https://images.unsplash.com/photo-1518495973542-4542c06a5843?w=1024&h=1024&auto=format&fit=crop&q=80', // cozy sunbeam/room
  synth: 'https://images.unsplash.com/photo-1618005182384-a83a8bd57fbe?w=1024&h=1024&auto=format&fit=crop&q=80', // abstract neon wave
  jazz: 'https://images.unsplash.com/photo-1511192336575-5a79af67a629?w=1024&h=1024&auto=format&fit=crop&q=80', // neon jazz sax/club
  focus: 'https://images.unsplash.com/photo-1447752875215-b2761acb3c5d?w=1024&h=1024&auto=format&fit=crop&q=80', // misty forest road
  acoustic: 'https://images.unsplash.com/photo-1504280390367-361c6d9f38f4?w=1024&h=1024&auto=format&fit=crop&q=80', // bonfire under stars
  cyber: 'https://images.unsplash.com/photo-1508739773434-c26b3d09e071?w=1024&h=1024&auto=format&fit=crop&q=80', // neon wet city street
  classical: 'https://images.unsplash.com/photo-1520523839897-bd0b52f945a0?w=1024&h=1024&auto=format&fit=crop&q=80', // grand piano keys
  summer: 'https://images.unsplash.com/photo-1507525428034-b723cf961d3e?w=1024&h=1024&auto=format&fit=crop&q=80', // tropical beach sunset
  metal: 'https://images.unsplash.com/photo-1508614589041-895b88991e3e?w=1024&h=1024&auto=format&fit=crop&q=80', // electric guitar wall
  midnight: 'https://images.unsplash.com/photo-1492496913980-50134c307287?w=1024&h=1024&auto=format&fit=crop&q=80', // rainy window view
};

// ── Mock Playlists & Tracks (Including Radio Playlist 0) ──────
const PLAYLISTS = [
  {
    index: 0,
    playlist_id: 'snapdog:radio',
    name: 'Radio',
    cover_art: '/assets/radio-cover.png',
    tracks: [
      { id: 'radio_0', title: 'Groove Salad (SomaFM)', artist: 'Radio', album: 'Ambient/Chill Beats', duration: 0, url: 'https://ice1.somafm.com/groovesalad-128-mp3' },
      { id: 'radio_1', title: 'Lofi Girl Radio', artist: 'Radio', album: 'Focus & Study Beats', duration: 0, url: 'https://lofigirl.com/' },
      { id: 'radio_2', title: 'BBC Radio 6 Music', artist: 'Radio', album: 'Alternative & Indie', duration: 0, url: 'https://stream.live.vc.bbcmedia.co.uk/bbc_6music' },
      { id: 'radio_3', title: 'KEXP Seattle', artist: 'Radio', album: 'Where the Music Matters', duration: 0, url: 'https://kexp-mp3-128.streamguys1.com/kexp128.mp3' },
      { id: 'radio_4', title: 'FIP Radio (Paris)', artist: 'Radio', album: 'Eclectic Radio France', duration: 0, url: 'https://stream.radiofrance.fr/fip/fip.m3u8' },
      { id: 'radio_5', title: 'Jazz24 (Seattle)', artist: 'Radio', album: 'Classic & Modern Jazz', duration: 0, url: 'https://live.wshu.org/jazz24' },
      { id: 'radio_6', title: 'Ibiza Global Radio', artist: 'Radio', album: 'Electronic House', duration: 0, url: 'https://ibizaglobalradio.live-streams.nl/' },
      { id: 'radio_7', title: 'Rock Antenne', artist: 'Radio', album: 'Classic Rock & Metal', duration: 0, url: 'https://stream.rockantenne.de/rockantenne/stream/mp3' },
      { id: 'radio_8', title: 'Space Station Soma', artist: 'Radio', album: 'Spaced Out Ambient', duration: 0, url: 'https://ice1.somafm.com/spacestation-128-mp3' },
      { id: 'radio_9', title: 'Cinemix', artist: 'Radio', album: 'Soundtracks & Orchestral', duration: 0, url: 'https://cinemix.stationplaylist.com/g2.aac' },
    ]
  },
  {
    index: 1,
    playlist_id: 'subsonic:demo-1',
    name: 'Lofi Chill Study',
    cover_art: COVERS.lofi,
    tracks: [
      { id: 'p1_t1', title: 'Coffee & Chill', artist: 'Dreamy Sloth', album: 'Bedroom Beats', duration: 165 },
      { id: 'p1_t2', title: 'Rainy Day Cafe', artist: 'Pluviophile', album: 'Warm Brews', duration: 190 },
      { id: 'p1_t3', title: 'Blanket Fort', artist: 'Snuggle Collective', album: 'Cozy Tapes', duration: 140 },
      { id: 'p1_t4', title: 'Floating Dust', artist: 'Hazy Sunbeam', album: 'Bedroom Beats', duration: 180 },
      { id: 'p1_t5', title: 'Homework Helper', artist: 'Focus Flow', album: 'Cozy Tapes', duration: 155 },
    ]
  },
  {
    index: 2,
    playlist_id: 'subsonic:demo-2',
    name: 'Synthwave Retro Drive',
    cover_art: COVERS.synth,
    tracks: [
      { id: 'p2_t1', title: 'Grid Runner', artist: 'Neon Vector', album: 'Outrun 1988', duration: 220 },
      { id: 'p2_t2', title: 'Laser Horizon', artist: 'Cyber Cruise', album: 'Grid Runner', duration: 245 },
      { id: 'p2_t3', title: 'Sunset Silhouette', artist: 'Analog Kid', album: 'Outrun 1988', duration: 210 },
      { id: 'p2_t4', title: 'Chrome Hearts', artist: 'Vapor Wave', album: 'Dream Drive', duration: 230 },
      { id: 'p2_t5', title: 'Digital Highway', artist: 'Outrun Legend', album: 'Grid Runner', duration: 250 },
    ]
  },
  {
    index: 3,
    playlist_id: 'subsonic:demo-3',
    name: 'Smooth Coffeehouse Jazz',
    cover_art: COVERS.jazz,
    tracks: [
      { id: 'p3_t1', title: 'Blue Brew', artist: 'Vibe Quartet', album: 'Midnight Sessions', duration: 310 },
      { id: 'p3_t2', title: 'Velvet Saxophone', artist: 'Miles Ahead Trio', album: 'Smooth Coffeehouse Jazz', duration: 275 },
      { id: 'p3_t3', title: 'Rainy Alley Waltz', artist: 'Billie Keys', album: 'Midnight Sessions', duration: 290 },
      { id: 'p3_t4', title: 'Espresso Solo', artist: 'The Coffee Trio', album: 'Smooth Coffeehouse Jazz', duration: 240 },
      { id: 'p3_t5', title: 'Warm Brass', artist: 'Smooth Operators', album: 'Warm Brass EP', duration: 300 },
    ]
  },
  {
    index: 4,
    playlist_id: 'subsonic:demo-4',
    name: 'Deep Focus Ambient',
    cover_art: COVERS.focus,
    tracks: [
      { id: 'p4_t1', title: 'Misty Canopy', artist: 'Forest Echo', album: 'Green Noise', duration: 420 },
      { id: 'p4_t2', title: 'Static Clouds', artist: 'Binaural Drift', album: 'Theta Waves', duration: 380 },
      { id: 'p4_t3', title: 'Submerged Thoughts', artist: 'Deep Sea Drones', album: 'Green Noise', duration: 480 },
      { id: 'p4_t4', title: 'Stellar Wind', artist: 'Cosmic Drone', album: 'Solfeggio Frequencies', duration: 360 },
      { id: 'p4_t5', title: 'Restless Mind', artist: 'Quiet Brain', album: 'Theta Waves', duration: 410 },
    ]
  },
  {
    index: 5,
    playlist_id: 'subsonic:demo-5',
    name: 'Acoustic Campfire',
    cover_art: COVERS.acoustic,
    tracks: [
      { id: 'p5_t1', title: 'Pine Needle Path', artist: 'The Woodlander', album: 'Acoustic Campfire', duration: 195 },
      { id: 'p5_t2', title: 'Sparks Fly Upward', artist: 'Stargazer Folk', album: 'Fireside Sessions', duration: 215 },
      { id: 'p5_t3', title: 'Guitar in the Mist', artist: 'Mountain Whisper', album: 'Acoustic Campfire', duration: 180 },
      { id: 'p5_t4', title: 'Cabin Waltz', artist: 'Lake Cabin', album: 'Fireside Sessions', duration: 205 },
      { id: 'p5_t5', title: 'Fading Embers', artist: 'Driftwood', album: 'Driftwood Folk', duration: 190 },
    ]
  },
  {
    index: 6,
    playlist_id: 'subsonic:demo-6',
    name: 'Cyberpunk Underground',
    cover_art: COVERS.cyber,
    tracks: [
      { id: 'p6_t1', title: 'Neon Syndicate', artist: 'Hack0r', album: 'Cyberpunk Underground', duration: 260 },
      { id: 'p6_t2', title: 'Hologram Alley', artist: 'System Crash', album: 'Glitch City', duration: 285 },
      { id: 'p6_t3', title: 'Acid Rain', artist: 'Black Ice', album: 'Cyberpunk Underground', duration: 240 },
      { id: 'p6_t4', title: 'Chiba City Port', artist: 'Case & Molly', album: 'Neuromancers', duration: 270 },
      { id: 'p6_t5', title: 'Netrunner', artist: 'Proxy server', album: 'Glitch City', duration: 295 },
    ]
  },
  {
    index: 7,
    playlist_id: 'subsonic:demo-7',
    name: 'Classical Solitude',
    cover_art: COVERS.classical,
    tracks: [
      { id: 'p7_t1', title: 'Nocturne in G minor', artist: 'Frederic Mock', album: 'Romantic Solitude', duration: 290 },
      { id: 'p7_t2', title: 'Gymnopedie No. 1', artist: 'Erik Mock', album: 'Classical Solitude', duration: 200 },
      { id: 'p7_t3', title: 'Moonlight Mock', artist: 'Ludwig Mock', album: 'Romantic Solitude', duration: 380 },
      { id: 'p7_t4', title: 'Prelude in C Major', artist: 'Johann Sebastian Mock', album: 'Classical Solitude', duration: 150 },
      { id: 'p7_t5', title: 'Air on a G String', artist: 'Sebastian Strings', album: 'Classical Solitude', duration: 260 },
    ]
  },
  {
    index: 8,
    playlist_id: 'subsonic:demo-8',
    name: 'Summer Beach Vibes',
    cover_art: COVERS.summer,
    tracks: [
      { id: 'p8_t1', title: 'Salty Breeze', artist: 'Island Boy', album: 'Summer Beach Vibes', duration: 200 },
      { id: 'p8_t2', title: 'Tropic Shore', artist: 'Sun Chaser', album: 'Tropic Shore', duration: 185 },
      { id: 'p8_t3', title: 'Coconut Groove', artist: 'Cabana Beats', album: 'Summer Beach Vibes', duration: 195 },
      { id: 'p8_t4', title: 'Golden Hour', artist: 'Sunset Cruise', album: 'Sun Chaser', duration: 215 },
      { id: 'p8_t5', title: 'Tide Pool', artist: 'Swell', album: 'Tropic Shore', duration: 175 },
    ]
  },
  {
    index: 9,
    playlist_id: 'subsonic:demo-9',
    name: 'Heavy Metal Workout',
    cover_art: COVERS.metal,
    tracks: [
      { id: 'p9_t1', title: 'Iron Grind', artist: 'Thrash Master', album: 'Heavy Metal Workout', duration: 250 },
      { id: 'p9_t2', title: 'Doom Amplifier', artist: 'Fuzz Lord', album: 'Riffs of Doom', duration: 290 },
      { id: 'p9_t3', title: 'Anvil Strike', artist: 'Forge Fire', album: 'Heavy Metal Workout', duration: 235 },
      { id: 'p9_t4', title: 'Double Bass Storm', artist: 'Slayer of Mocks', album: 'Riffs of Doom', duration: 275 },
      { id: 'p9_t5', title: 'Voltage Shred', artist: 'Circuit Breaker', album: 'Voltage Shred', duration: 245 },
    ]
  },
  {
    index: 10,
    playlist_id: 'subsonic:demo-10',
    name: 'Midnight Melancholy',
    cover_art: COVERS.midnight,
    tracks: [
      { id: 'p10_t1', title: 'Quiet Streets', artist: 'Sodden Soul', album: 'Midnight Melancholy', duration: 210 },
      { id: 'p10_t2', title: 'Headlight Glow', artist: 'Foggy Glass', album: 'Wet Pavement', duration: 230 },
      { id: 'p10_t3', title: 'Neon Reflection', artist: 'Night Owl', album: 'Midnight Melancholy', duration: 245 },
      { id: 'p10_t4', title: 'Cold Coffee', artist: 'Wasted Hours', album: 'Wet Pavement', duration: 195 },
      { id: 'p10_t5', title: 'Unanswered Call', artist: 'Hollow Tone', album: 'Midnight Melancholy', duration: 225 },
    ]
  }
];

// Helper to calculate total song counts and durations for playlist responses
const plInfoList = PLAYLISTS.map((pl) => ({
  index: pl.index,
  playlist_id: pl.playlist_id,
  name: pl.name,
  song_count: pl.tracks.length,
  duration: pl.tracks.reduce((acc, t) => acc + t.duration, 0),
  cover_art: pl.index === 0 ? '/assets/radio-cover.png' : pl.cover_art,
}));

// ── Mock System State ─────────────────────────────────────────

// Dockerfile.demo bakes /app/VERSION from the workspace Cargo.toml at build
// time — the same source env!("CARGO_PKG_VERSION") reads for the real server —
// so the demo never drifts from the version actually shipped. Falls back to a
// clearly-marked placeholder when run outside that Docker build (e.g. `node
// server.js` directly for local dev).
const SNAPDOG_VERSION = (() => {
  try {
    return fs.readFileSync(path.join(__dirname, 'VERSION'), 'utf8').trim();
  } catch {
    return '0.0.0-dev';
  }
})();

let systemStatus = {
  version: `${SNAPDOG_VERSION}-demo`,
  zones: 3,
  clients: 6,
  radios: PLAYLISTS[0].tracks.length, // 10 radios
};

let versionInfo = {
  version: `${SNAPDOG_VERSION}-demo`,
  rust_version: 'rustc 1.78.0 (mock)',
  name: 'SnapDog Demo Server',
};

// Speakers list
const SPEAKERS = [
  'Custom Flat EQ',
  'Genelec 8030C',
  'Sonos One (Gen 2)',
  'JBL Control 1 Pro',
  'KEF Q150 Bookcase',
];

// Initial mock EQ bands (10 bands)
const defaultEqBands = [
  { type: 'low_shelf', freq: 31, gain: 0, q: 0.7 },
  { type: 'peaking', freq: 62, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 125, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 250, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 500, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 1000, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 2000, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 4000, gain: 0, q: 1.0 },
  { type: 'peaking', freq: 8000, gain: 0, q: 1.0 },
  { type: 'high_shelf', freq: 16000, gain: 0, q: 0.7 },
];

const PRESETS = {
  flat: [],
  bass_boost: [
    { type: 'low_shelf', freq: 100, gain: 6.0, q: 0.7 }
  ],
  treble_boost: [
    { type: 'high_shelf', freq: 8000, gain: 4.0, q: 0.7 }
  ],
  vocal: [
    { type: 'peaking', freq: 200, gain: -2.0, q: 1.0 },
    { type: 'peaking', freq: 2500, gain: 3.0, q: 1.0 }
  ],
  loudness: [
    { type: 'low_shelf', freq: 60, gain: 4.0, q: 0.7 },
    { type: 'peaking', freq: 1000, gain: 1.0, q: 0.5 },
    { type: 'high_shelf', freq: 10000, gain: 3.0, q: 0.7 }
  ],
  rock: [
    { type: 'peaking', freq: 80, gain: 3.0, q: 0.8 },
    { type: 'peaking', freq: 400, gain: -1.5, q: 1.0 },
    { type: 'peaking', freq: 3000, gain: 2.0, q: 1.2 },
    { type: 'high_shelf', freq: 10000, gain: 1.5, q: 0.7 }
  ],
  jazz: [
    { type: 'low_shelf', freq: 100, gain: 2.0, q: 0.7 },
    { type: 'peaking', freq: 1000, gain: -1.0, q: 0.8 },
    { type: 'peaking', freq: 4000, gain: 1.5, q: 1.0 }
  ],
  classical: [
    { type: 'low_shelf', freq: 60, gain: 1.5, q: 0.7 },
    { type: 'peaking', freq: 500, gain: -0.5, q: 0.8 },
    { type: 'peaking', freq: 8000, gain: 1.0, q: 0.7 },
    { type: 'high_shelf', freq: 14000, gain: 1.5, q: 0.7 }
  ],
  electronic: [
    { type: 'peaking', freq: 50, gain: 4.0, q: 0.8 },
    { type: 'peaking', freq: 300, gain: -2.0, q: 1.0 },
    { type: 'peaking', freq: 5000, gain: 2.5, q: 1.2 }
  ],
  late_night: [
    { type: 'low_shelf', freq: 50, gain: -3.0, q: 0.7 },
    { type: 'peaking', freq: 2000, gain: 2.0, q: 1.0 },
    { type: 'high_shelf', freq: 10000, gain: -2.0, q: 0.7 }
  ]
};

const SPEAKER_PROFILES = {
  'Custom Flat EQ': [
    { type: 'low_shelf', freq: 31, gain: 0, q: 0.7 },
    { type: 'peaking', freq: 62, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 125, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 250, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 500, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 1000, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 2000, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 4000, gain: 0, q: 1.0 },
    { type: 'peaking', freq: 8000, gain: 0, q: 1.0 },
    { type: 'high_shelf', freq: 16000, gain: 0, q: 0.7 }
  ],
  'Genelec 8030C': [
    { type: 'low_shelf', freq: 31, gain: -4.0, q: 0.7 },
    { type: 'peaking', freq: 62, gain: -2.0, q: 1.0 },
    { type: 'peaking', freq: 125, gain: 1.5, q: 1.0 },
    { type: 'peaking', freq: 250, gain: -0.8, q: 1.0 },
    { type: 'peaking', freq: 500, gain: 0.5, q: 1.0 },
    { type: 'peaking', freq: 1000, gain: -0.3, q: 1.0 },
    { type: 'peaking', freq: 2000, gain: 1.2, q: 1.0 },
    { type: 'peaking', freq: 4000, gain: -0.5, q: 1.0 },
    { type: 'peaking', freq: 8000, gain: 0.8, q: 1.0 },
    { type: 'high_shelf', freq: 16000, gain: -1.0, q: 0.7 }
  ],
  'Sonos One (Gen 2)': [
    { type: 'low_shelf', freq: 31, gain: 5.0, q: 0.7 },
    { type: 'peaking', freq: 62, gain: 3.5, q: 1.0 },
    { type: 'peaking', freq: 125, gain: -2.0, q: 1.0 },
    { type: 'peaking', freq: 250, gain: 1.0, q: 1.0 },
    { type: 'peaking', freq: 500, gain: -1.5, q: 1.0 },
    { type: 'peaking', freq: 1000, gain: 2.5, q: 1.0 },
    { type: 'peaking', freq: 2000, gain: -1.0, q: 1.0 },
    { type: 'peaking', freq: 4000, gain: 1.8, q: 1.0 },
    { type: 'peaking', freq: 8000, gain: -2.0, q: 1.0 },
    { type: 'high_shelf', freq: 16000, gain: 3.0, q: 0.7 }
  ],
  'JBL Control 1 Pro': [
    { type: 'low_shelf', freq: 31, gain: -8.0, q: 0.7 },
    { type: 'peaking', freq: 62, gain: -5.0, q: 1.0 },
    { type: 'peaking', freq: 125, gain: 3.0, q: 1.0 },
    { type: 'peaking', freq: 250, gain: -2.5, q: 1.0 },
    { type: 'peaking', freq: 500, gain: 1.8, q: 1.0 },
    { type: 'peaking', freq: 1000, gain: -3.5, q: 1.0 },
    { type: 'peaking', freq: 2000, gain: 2.0, q: 1.0 },
    { type: 'peaking', freq: 4000, gain: -1.5, q: 1.0 },
    { type: 'peaking', freq: 8000, gain: 4.0, q: 1.0 },
    { type: 'high_shelf', freq: 16000, gain: 6.0, q: 0.7 }
  ],
  'KEF Q150 Bookcase': [
    { type: 'low_shelf', freq: 31, gain: -1.5, q: 0.7 },
    { type: 'peaking', freq: 62, gain: 1.5, q: 1.0 },
    { type: 'peaking', freq: 125, gain: -1.0, q: 1.0 },
    { type: 'peaking', freq: 250, gain: 0.8, q: 1.0 },
    { type: 'peaking', freq: 500, gain: -1.2, q: 1.0 },
    { type: 'peaking', freq: 1000, gain: 1.5, q: 1.0 },
    { type: 'peaking', freq: 2000, gain: -0.5, q: 1.0 },
    { type: 'peaking', freq: 4000, gain: 1.0, q: 1.0 },
    { type: 'peaking', freq: 8000, gain: -0.5, q: 1.0 },
    { type: 'high_shelf', freq: 16000, gain: 1.0, q: 0.7 }
  ]
};

// The demo's equalizer has at most DEMO_MAX_EQ_BANDS bands, set once in Dockerfile.demo for
// both this backend and the web UI build. Longer band lists, such as the ten-band speaker
// profiles, are thinned out evenly so the low and the high shelf stay. Without the variable
// (a local run), the real server's limit applies.
const SERVER_MAX_EQ_BANDS = 10;
const configuredMaxBands = Number.parseInt(process.env.DEMO_MAX_EQ_BANDS ?? '', 10);
const MAX_EQ_BANDS = Number.isInteger(configuredMaxBands) && configuredMaxBands >= 2
  ? Math.min(configuredMaxBands, SERVER_MAX_EQ_BANDS)
  : SERVER_MAX_EQ_BANDS;
const fitBands = (bands) => {
  if (bands.length <= MAX_EQ_BANDS) return bands;
  return Array.from({ length: MAX_EQ_BANDS }, (_, i) =>
    bands[Math.round((i * (bands.length - 1)) / (MAX_EQ_BANDS - 1))]);
};
const tooManyBands = (body) => Array.isArray(body && body.bands) && body.bands.length > MAX_EQ_BANDS;
const BANDS_ERROR = { error: `The demo equalizer has at most ${MAX_EQ_BANDS} bands` };

const mockEqConfig = (enabled = false, preset = null, bands = null) => {
  let activeBands = bands ? JSON.parse(JSON.stringify(bands)) : JSON.parse(JSON.stringify(defaultEqBands));
  
  if (preset) {
    if (preset.startsWith('spinorama:')) {
      const spName = preset.slice('spinorama:'.length);
      if (SPEAKER_PROFILES[spName]) {
        activeBands = JSON.parse(JSON.stringify(SPEAKER_PROFILES[spName]));
      }
    } else if (PRESETS[preset]) {
      activeBands = JSON.parse(JSON.stringify(PRESETS[preset]));
    }
  }
  
  return {
    enabled,
    bands: fitBands(activeBands),
    preset,
  };
};

// Zones state. Object.create(null): req.params.id is an untrusted string used
// directly as a lookup key below (e.g. zones[req.params.id]) — a plain {}
// literal would let "__proto__" resolve to Object.prototype itself (still
// truthy, so it'd sail past the `if (!z) return 404` guards) and pollute it
// process-wide. A null-prototype object has no such accessor to hijack.
const zones = Object.assign(Object.create(null), {
  1: {
    index: 1,
    name: 'Living Room',
    icon: '🛋️',
    volume: 65,
    muted: false,
    playback: 'playing',
    source: 'airplay',
    shuffle: false,
    repeat: 'off',
    presence: false,
    presence_enabled: true,
    presence_timer_active: false,
    eq: mockEqConfig(true),
    track_index: null,
    playlist_index: null,
    position_ms: 32000,
    airplay_meta: {
      title: 'AirPlay Audio Stream',
      artist: "Fabian's iPhone",
      album: 'AirPlay Connection',
      cover_url: 'https://images.unsplash.com/photo-1511671782779-c97d3d27a1d4?w=1024&h=1024&auto=format&fit=crop&q=80', // micro/headphone
      duration_ms: 0,
      seekable: false,
    }
  },
  2: {
    index: 2,
    name: 'Kitchen',
    icon: '🍳',
    volume: 40,
    muted: false,
    playback: 'playing',
    source: 'radio',
    shuffle: false,
    repeat: 'off',
    presence: false,
    presence_enabled: true,
    presence_timer_active: false,
    eq: mockEqConfig(false),
    track_index: 0, // SomaFM Groove Salad
    playlist_index: 0, // Radio playlist
    position_ms: 45000,
  },
  3: {
    index: 3,
    name: 'Patio',
    icon: '🌳',
    volume: 50,
    muted: false,
    playback: 'playing',
    source: 'subsonic_playlist',
    shuffle: false,
    repeat: 'playlist',
    presence: false,
    presence_enabled: true,
    presence_timer_active: false,
    eq: mockEqConfig(false),
    track_index: 0,
    playlist_index: 1, // Lofi Chill
    position_ms: 12000,
  }
});

// Clients state. Object.create(null) — see the zones declaration above for why.
const clients = Object.assign(Object.create(null), {
  1: {
    index: 1,
    name: 'Media Console',
    mac: '00:11:22:33:44:55',
    zone_index: 1,
    icon: '🔊',
    volume: 75,
    max_volume: 100,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 0,
    speaker: 'Genelec 8030C',
    eq: mockEqConfig(true, 'spinorama:Genelec 8030C'),
  },
  2: {
    index: 2,
    name: 'Bookshelf',
    mac: '00:11:22:33:44:56',
    zone_index: 1,
    icon: '🔊',
    volume: 75,
    max_volume: 100,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 0,
    speaker: 'KEF Q150 Bookcase',
    eq: mockEqConfig(true, 'spinorama:KEF Q150 Bookcase'),
  },
  3: {
    index: 3,
    name: 'Kitchen Ceiling',
    mac: '00:11:22:33:44:57',
    zone_index: 2,
    icon: '🔊',
    volume: 50,
    max_volume: 85,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 20,
    speaker: 'Sonos One (Gen 2)',
    eq: mockEqConfig(false, 'spinorama:Sonos One (Gen 2)'),
  },
  4: {
    index: 4,
    name: 'Patio Pergola',
    mac: '00:11:22:33:44:58',
    zone_index: 3,
    icon: '📢',
    volume: 60,
    max_volume: 100,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 0,
    speaker: 'JBL Control 1 Pro',
    eq: mockEqConfig(false, 'spinorama:JBL Control 1 Pro'),
  },
  5: {
    index: 5,
    name: 'Kitchen Island',
    mac: '00:11:22:33:44:5a',
    zone_index: 2,
    icon: '🔊',
    volume: 50,
    max_volume: 85,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 20,
    speaker: 'Sonos One (Gen 2)',
    eq: mockEqConfig(false, 'spinorama:Sonos One (Gen 2)'),
  },
  6: {
    index: 6,
    name: 'Poolside',
    mac: '00:11:22:33:44:5b',
    zone_index: 3,
    icon: '📢',
    volume: 60,
    max_volume: 100,
    muted: false,
    connected: true,
    is_snapdog: true,
    latency: 0,
    speaker: 'Custom Flat EQ',
    eq: mockEqConfig(false, 'spinorama:Custom Flat EQ'),
  }
});

let knxProgrammingMode = false;

// ── WebSocket Helper Functions ───────────────────────────────

function broadcast(notification) {
  const payload = JSON.stringify(notification);
  wss.clients.forEach((client) => {
    if (client.readyState === WebSocket.OPEN) {
      client.send(payload);
    }
  });
}

function getTrackMetadata(zoneId) {
  const zone = zones[zoneId];
  if (!zone) return null;

  if (zone.source === 'idle') {
    return null;
  }

  if (zone.source === 'airplay') {
    return {
      title: zone.airplay_meta.title,
      artist: zone.airplay_meta.artist,
      album: zone.airplay_meta.album,
      album_artist: zone.airplay_meta.artist,
      genre: 'AirPlay',
      year: new Date().getFullYear(),
      track_number: 1,
      disc_number: 1,
      duration_ms: zone.airplay_meta.duration_ms,
      position_ms: zone.position_ms,
      seekable: zone.airplay_meta.seekable,
      bitrate_kbps: 256,
      content_type: 'audio/alac',
      sample_rate: 44100,
      source: 'AirPlay',
      cover_url: zone.airplay_meta.cover_url,
      playlist_index: null,
      playlist_id: null,
      playlist_name: null,
      playlist_total: null,
      playlist_track_index: null,
      playlist_track_count: null,
      can_playlist_next: false,
      can_playlist_prev: false,
      can_next: false,
      can_prev: false,
    };
  }

  // Radio stations source
  if (zone.source === 'radio' && zone.track_index !== null) {
    const pl = PLAYLISTS.find(p => p.index === 0);
    if (pl) {
      const track = pl.tracks[zone.track_index];
      if (track) {
        return {
          title: track.title,
          artist: track.artist,
          album: track.album,
          album_artist: track.artist,
          genre: 'Internet Radio',
          year: new Date().getFullYear(),
          track_number: zone.track_index + 1,
          disc_number: 1,
          duration_ms: 0, // 0 means stream/infinite
          position_ms: zone.position_ms,
          seekable: false,
          bitrate_kbps: 128,
          content_type: 'audio/mp3',
          sample_rate: 44100,
          source: 'Radio',
          cover_url: `/api/v1/media/playlists/0/tracks/${zone.track_index}/cover`,
          playlist_index: 0,
          playlist_id: 'snapdog:radio',
          playlist_name: 'Radio',
          playlist_total: pl.tracks.length,
          playlist_track_index: zone.track_index,
          playlist_track_count: pl.tracks.length,
          can_playlist_next: zone.track_index < pl.tracks.length - 1,
          can_playlist_prev: zone.track_index > 0,
          can_next: false,
          can_prev: false,
        };
      }
    }
  }

  // Subsonic playlists (1+)
  if (zone.playlist_index !== null && zone.track_index !== null) {
    const pl = PLAYLISTS.find(p => p.index === zone.playlist_index);
    if (pl) {
      const track = pl.tracks[zone.track_index];
      if (track) {
        return {
          title: track.title,
          artist: track.artist,
          album: track.album,
          album_artist: track.artist,
          genre: 'Vocal / Instrumental',
          year: 2026,
          track_number: zone.track_index + 1,
          disc_number: 1,
          duration_ms: track.duration * 1000,
          position_ms: zone.position_ms,
          seekable: true,
          bitrate_kbps: 320,
          content_type: 'audio/mp3',
          sample_rate: 48000,
          source: 'Subsonic',
          cover_url: pl.cover_art,
          playlist_index: pl.index,
          playlist_id: pl.playlist_id,
          playlist_name: pl.name,
          playlist_total: pl.tracks.length,
          playlist_track_index: zone.track_index,
          playlist_track_count: pl.tracks.length,
          can_playlist_next: zone.track_index < pl.tracks.length - 1,
          can_playlist_prev: zone.track_index > 0,
          can_next: zone.track_index < pl.tracks.length - 1,
          can_prev: zone.track_index > 0,
        };
      }
    }
  }

  return null;
}

/** Track metadata of a zone that plays nothing, as the real server reports it. */
function idleTrackMetadata(zone) {
  return {
    title: '', artist: '', album: '', album_artist: null, genre: null, year: null,
    track_number: null, disc_number: null, duration_ms: 0, position_ms: zone.position_ms,
    seekable: false, bitrate_kbps: null, content_type: null, sample_rate: null,
    source: zone.source, cover_url: null, playlist_index: null, playlist_id: null,
    playlist_name: null, playlist_total: null, playlist_track_index: null,
    playlist_track_count: null, can_playlist_next: false, can_playlist_prev: false,
    can_next: false, can_prev: false,
  };
}

// Generate the full zone notification payload for client updates
function buildWsZoneChanged(zoneId) {
  const zone = zones[zoneId];
  const meta = getTrackMetadata(zoneId);
  return {
    type: 'zone_changed',
    zone: Number(zoneId),
    playback: zone.playback,
    source: zone.source,
    shuffle: zone.shuffle,
    repeat: zone.repeat,
    title: meta ? meta.title : '',
    artist: meta ? meta.artist : '',
    album: meta ? meta.album : '',
    album_artist: meta ? meta.album_artist : null,
    genre: meta ? meta.genre : null,
    year: meta ? meta.year : null,
    track_number: meta ? meta.track_number : null,
    disc_number: meta ? meta.disc_number : null,
    duration_ms: meta ? meta.duration_ms : 0,
    position_ms: zone.position_ms,
    seekable: meta ? meta.seekable : false,
    cover_url: meta ? meta.cover_url : null,
    bitrate_kbps: meta ? meta.bitrate_kbps : null,
    content_type: meta ? meta.content_type : null,
    sample_rate: meta ? meta.sample_rate : null,
    track_index: meta ? meta.playlist_track_index : null,
    track_count: meta ? meta.playlist_track_count : null,
    playlist_index: meta ? meta.playlist_index : null,
    playlist_id: meta ? meta.playlist_id : null,
    playlist_name: meta ? meta.playlist_name : null,
    playlist_total: meta ? meta.playlist_total : null,
    can_playlist_next: meta ? meta.can_playlist_next : false,
    can_playlist_prev: meta ? meta.can_playlist_prev : false,
    can_next: meta ? meta.can_next : false,
    can_prev: meta ? meta.can_prev : false,
    volume: zone.volume,
    muted: zone.muted,
  };
}

function buildWsClientStateChanged(clientId) {
  const client = clients[clientId];
  return {
    type: 'client_state_changed',
    client: Number(clientId),
    name: client.name,
    latency_ms: client.latency,
    volume: client.volume,
    muted: client.muted,
    connected: client.connected,
    zone: client.zone_index,
    is_snapdog: client.is_snapdog,
  };
}

// ── Playback Simulation Loop (1s ticker) ──────────────────────

// DEMO_SIMULATION=off stops the playback and presence simulation (the contract test).
const SIMULATION = process.env.DEMO_SIMULATION !== 'off';

if (SIMULATION) setInterval(() => {
  Object.keys(zones).forEach((id) => {
    const zone = zones[id];
    if (zone.playback === 'playing') {
      const meta = getTrackMetadata(zone.index);
      if (zone.source === 'airplay' || zone.source === 'radio') {
        // AirPlay & Radio streams just tick up indefinitely (live streams)
        zone.position_ms += 1000;
        broadcast(buildWsZoneChanged(zone.index));
      } else if (meta && meta.duration_ms > 0) {
        zone.position_ms += 1000;
        if (zone.position_ms >= meta.duration_ms) {
          // Track ended - advance to next or repeat
          zone.position_ms = 0;
          const pl = PLAYLISTS.find(p => p.index === zone.playlist_index);
          if (pl) {
            if (zone.repeat === 'track') {
              // Stay on current track
            } else if (zone.track_index < pl.tracks.length - 1) {
              zone.track_index++;
            } else if (zone.repeat === 'playlist') {
              zone.track_index = 0;
            } else {
              zone.playback = 'stopped';
              zone.position_ms = 0;
            }
          }
          broadcast(buildWsZoneChanged(zone.index));
        } else {
          // The real server reports the position with zone_changed (zone_progress is
          // reserved and never sent).
          broadcast(buildWsZoneChanged(zone.index));
        }
      }
    }
  });
}, 1000);

// ── Presence Simulation Loop (KNX-driven in the real server; here just a
// believable, occasional toggle so the demo shows zone_presence_changed at
// all) ──────────────────────────────────────────────────────────
if (SIMULATION) setInterval(() => {
  const candidates = Object.values(zones).filter((z) => z.presence_enabled);
  if (candidates.length === 0) return;
  const zone = candidates[Math.floor(Math.random() * candidates.length)];
  zone.presence = !zone.presence;
  zone.presence_timer_active = !zone.presence && zone.playback === 'playing';
  broadcast({
    type: 'zone_presence_changed',
    zone: zone.index,
    presence: zone.presence,
    enabled: zone.presence_enabled,
    timer_active: zone.presence_timer_active,
  });
}, 30000);

// ── Express REST API Routes ──────────────────────────────────

// Health Checks
app.get('/health', (req, res) => res.json({ status: 'healthy', zones: Object.keys(zones).length, clients: Object.keys(clients).length }));
app.get('/health/ready', (req, res) => res.send('ready'));
app.get('/health/live', (req, res) => res.send('live'));

// System
app.get('/api/v1/system/status', (req, res) => res.json(systemStatus));
app.get('/api/v1/system/version', (req, res) => res.json(versionInfo));

// Speakers
app.get('/api/v1/speakers', (req, res) => res.json(SPEAKERS));

// KNX
app.get('/api/v1/knx/device-status', (_req, res) => res.json({
  online: true,
  programmed: false,
  configured: false,
  programming_mode: knxProgrammingMode,
  individual_address: '15.15.255',
  group_addresses: 0,
  associations: 0,
}));
app.get('/api/v1/knx/programming-mode', (req, res) => res.json(knxProgrammingMode));
app.put('/api/v1/knx/programming-mode', (req, res) => {
  knxProgrammingMode = !!req.body;
  res.json(knxProgrammingMode);
});

// Mirrors the real server's embedded .knxprod identity (knx/group_objects.rs) so
// the number shown here matches what a real device would report.
app.get('/api/v1/knx/product-info', (req, res) => res.json({
  app_version: 15,
  application_number: '0xFF01',
  hardware_version: 1,
}));

// The demo has no real ETS product database to embed (that's a signed release
// artifact, not something to fake) — serve a placeholder with the same
// filename/content-type so the download button still works end to end.
app.get('/api/v1/knx/knxprod', (req, res) => {
  const placeholder = Buffer.from(
    'This is a placeholder .knxprod for the SnapDog demo site.\n' +
    'Download the real product database from your own SnapDog device instead.\n'
  );
  res.set('Content-Type', 'application/octet-stream');
  res.set('Content-Disposition', 'attachment; filename="snapdog.knxprod"');
  res.send(placeholder);
});

// Media / Playlists
app.get('/api/v1/media/playlists', (req, res) => res.json(plInfoList));
function findPlaylistByIndex(raw) {
  if (!/^\d+$/.test(String(raw))) return undefined;
  return PLAYLISTS.find(p => p.index === parseInt(raw, 10));
}
function findPlaylistById(raw) {
  return typeof raw === 'string' ? PLAYLISTS.find(p => p.playlist_id === raw) : undefined;
}
/** `PlaylistDetails`, as `GET /media/playlists/{index}` answers it. */
function playlistDetails(pl) {
  return { index: pl.index, playlist_id: pl.playlist_id, name: pl.name, tracks: pl.tracks.length };
}
function playlistTracksInfo(pl) {
  return pl.tracks.map((t, idx) => ({
    id: t.id,
    title: t.title,
    artist: t.artist,
    album: t.album,
    duration: t.duration,
    track: idx + 1,
    cover_art: pl.index === 0 ? `/api/v1/media/playlists/0/tracks/${idx}/cover` : pl.cover_art,
  }));
}
app.get('/api/v1/media/playlists/by-id/:playlistId', (req, res) => {
  const pl = findPlaylistById(req.params.playlistId);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  res.json(playlistDetails(pl));
});
app.get('/api/v1/media/playlists/by-id/:playlistId/tracks', (req, res) => {
  const pl = findPlaylistById(req.params.playlistId);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  res.json(playlistTracksInfo(pl));
});
app.get('/api/v1/media/playlists/:id', (req, res) => {
  const pl = findPlaylistByIndex(req.params.id);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  res.json(playlistDetails(pl));
});
app.get('/api/v1/media/playlists/:id/tracks', (req, res) => {
  const pl = findPlaylistByIndex(req.params.id);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  res.json(playlistTracksInfo(pl));
});
app.get('/api/v1/media/playlists/:id/tracks/:idx', (req, res) => {
  const pl = PLAYLISTS.find(p => p.index === parseInt(req.params.id));
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  const idx = parseInt(req.params.idx);
  const track = pl.tracks[idx];
  if (!track) return res.status(404).json({ error: 'Track not found' });
  res.json({
    id: track.id,
    title: track.title,
    artist: track.artist,
    album: track.album,
    duration: track.duration,
    track: idx + 1,
    cover_art: pl.index === 0 ? `/api/v1/media/playlists/0/tracks/${idx}/cover` : pl.cover_art,
  });
});

// Cover art redirection
app.get('/api/v1/media/playlists/:id/cover', (req, res) => {
  const plId = parseInt(req.params.id);
  if (plId === 0) {
    res.redirect('/assets/radio-cover.png');
  } else {
    const pl = PLAYLISTS.find(p => p.index === plId);
    if (pl && pl.cover_art) {
      res.redirect(pl.cover_art);
    } else {
      res.status(404).send('Cover not found');
    }
  }
});

app.get('/api/v1/media/playlists/:id/tracks/:idx/cover', (req, res) => {
  const plId = parseInt(req.params.id);
  const trackIdx = parseInt(req.params.idx);
  
  if (plId === 0) {
    const radioCovers = [
      COVERS.lofi,       // Groove Salad
      COVERS.midnight,   // Lofi Girl
      COVERS.acoustic,   // BBC 6 Music
      COVERS.jazz,       // KEXP
      COVERS.cyber,      // FIP
      COVERS.classical,  // Jazz24
      COVERS.summer,     // Ibiza Global
      COVERS.metal,      // Rock Antenne
      COVERS.synth,      // Space Station Soma
      COVERS.focus,      // Cinemix
    ];
    const cover = radioCovers[trackIdx] || COVERS.lofi;
    res.redirect(cover);
  } else {
    const pl = PLAYLISTS.find(p => p.index === plId);
    if (pl && pl.tracks[trackIdx]) {
      res.redirect(pl.cover_art);
    } else {
      res.status(404).send('Cover not found');
    }
  }
});

// Zones REST
app.get('/api/v1/zones', (req, res) => {
  res.json(Object.values(zones).map(z => ({
    index: z.index,
    name: z.name,
    icon: z.icon,
    volume: z.volume,
    muted: z.muted,
    playback: z.playback,
    source: z.source,
    shuffle: z.shuffle,
    repeat: z.repeat,
    presence: z.presence,
    presence_enabled: z.presence_enabled,
    presence_timer_active: z.presence_timer_active,
  })));
});

app.get('/api/v1/zones/count', (req, res) => res.json(Object.keys(zones).length));

app.get('/api/v1/zones/:id', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json({
    index: z.index,
    name: z.name,
    icon: z.icon,
    volume: z.volume,
    muted: z.muted,
    playback: z.playback,
    source: z.source,
    shuffle: z.shuffle,
    repeat: z.repeat,
    presence: z.presence,
    presence_enabled: z.presence_enabled,
    presence_timer_active: z.presence_timer_active,
  });
});

app.get('/api/v1/zones/:id/name', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.name);
});

app.get('/api/v1/zones/:id/icon', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.icon);
});

app.get('/api/v1/zones/:id/playback', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.playback);
});

app.get('/api/v1/zones/:id/clients', (req, res) => {
  const zoneId = parseInt(req.params.id);
  const clientIds = Object.values(clients)
    .filter(c => c.zone_index === zoneId)
    .map(c => c.index);
  res.json(clientIds);
});

// Zone Volume
app.get('/api/v1/zones/:id/volume', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.volume);
});

app.put('/api/v1/zones/:id/volume', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  const v = req.body;
  if (typeof v === 'string') {
    if (v.startsWith('+')) {
      z.volume = Math.min(100, z.volume + parseInt(v.slice(1)));
    } else if (v.startsWith('-')) {
      z.volume = Math.max(0, z.volume - parseInt(v.slice(1)));
    } else {
      z.volume = parseInt(v) || 0;
    }
  } else if (typeof v === 'number') {
    z.volume = Math.max(0, Math.min(100, v));
  }
  
  Object.values(clients).forEach(c => {
    if (c.zone_index === z.index && c.connected) {
      c.volume = z.volume;
      broadcast(buildWsClientStateChanged(c.index));
    }
  });

  res.json(z.volume);
  broadcast({
    type: 'zone_volume_changed',
    zone: z.index,
    volume: z.volume,
    muted: z.muted,
  });
});

// Zone Mute
app.get('/api/v1/zones/:id/mute', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.muted);
});

app.put('/api/v1/zones/:id/mute', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.muted = !!req.body;
  
  Object.values(clients).forEach(c => {
    if (c.zone_index === z.index && c.connected) {
      c.muted = z.muted;
      broadcast(buildWsClientStateChanged(c.index));
    }
  });

  res.sendStatus(200);
  broadcast({
    type: 'zone_volume_changed',
    zone: z.index,
    volume: z.volume,
    muted: z.muted,
  });
});

app.post('/api/v1/zones/:id/mute/toggle', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.muted = !z.muted;
  
  Object.values(clients).forEach(c => {
    if (c.zone_index === z.index && c.connected) {
      c.muted = z.muted;
      broadcast(buildWsClientStateChanged(c.index));
    }
  });

  res.sendStatus(200);
  broadcast({
    type: 'zone_volume_changed',
    zone: z.index,
    volume: z.volume,
    muted: z.muted,
  });
});

// Transport Controls
app.post('/api/v1/zones/:id/play', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  if (z.source === 'idle') {
    z.source = 'subsonic_playlist';
    z.playlist_index = 1;
    z.track_index = 0;
  }
  z.playback = 'playing';
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/pause', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.playback = 'paused';
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/stop', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.playback = 'stopped';
  z.position_ms = 0;
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/next', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  if (z.playlist_index !== null && z.track_index !== null) {
    const pl = PLAYLISTS.find(p => p.index === z.playlist_index);
    if (pl && z.track_index < pl.tracks.length - 1) {
      z.track_index++;
      z.position_ms = 0;
    }
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/previous', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  if (z.playlist_index !== null && z.track_index !== null) {
    if (z.track_index > 0) {
      z.track_index--;
      z.position_ms = 0;
    }
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

// Zone Shuffle & Repeat
app.get('/api/v1/zones/:id/shuffle', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.shuffle);
});

app.put('/api/v1/zones/:id/shuffle', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.shuffle = !!req.body;
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/shuffle/toggle', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.shuffle = !z.shuffle;
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.get('/api/v1/zones/:id/repeat', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.repeat);
});

app.put('/api/v1/zones/:id/repeat', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.repeat = req.body;
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/repeat/toggle', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const modes = ['off', 'track', 'playlist'];
  const idx = modes.indexOf(z.repeat);
  z.repeat = modes[(idx + 1) % modes.length];
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

// Zone Track Position
app.get('/api/v1/zones/:id/track/metadata', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  // Like the real server: an idle zone answers 200 with empty fields.
  res.json(getTrackMetadata(req.params.id) ?? idleTrackMetadata(z));
});

app.get('/api/v1/zones/:id/track/position', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.position_ms);
});

app.put('/api/v1/zones/:id/track/position', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  z.position_ms = req.body.position_ms || 0;
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.get('/api/v1/zones/:id/track/progress', (req, res) => {
  const z = zones[req.params.id];
  const meta = getTrackMetadata(req.params.id);
  if (!z || !meta || meta.duration_ms === 0) return res.json(0);
  res.json(z.position_ms / meta.duration_ms);
});

app.put('/api/v1/zones/:id/track/progress', (req, res) => {
  const z = zones[req.params.id];
  const meta = getTrackMetadata(req.params.id);
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  if (!meta || meta.duration_ms === 0) return res.sendStatus(200);
  z.position_ms = Math.round(req.body * meta.duration_ms);
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

// Zone Play Specifics
app.post('/api/v1/zones/:id/play/track', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const trackIdx = parseInt(req.body);
  if (z.playlist_index !== null) {
    const pl = PLAYLISTS.find(p => p.index === z.playlist_index);
    if (pl && pl.tracks[trackIdx]) {
      z.track_index = trackIdx;
      z.position_ms = 0;
      z.playback = 'playing';
      z.source = z.playlist_index === 0 ? 'radio' : 'subsonic_playlist';
    }
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/play/url', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });

  const url = req.body;
  // The real server only finds out a stream is bad once the decoder chokes on
  // it; the demo has no decoder, so use "doesn't even look like a URL" as its
  // stand-in trigger — lets the playback_error / error-toast UX be
  // demonstrated deliberately instead of only ever succeeding.
  if (!url || !/^https?:\/\//i.test(url)) {
    z.playback = 'stopped';
    z.source = 'idle';
    z.track_index = null;
    z.playlist_index = null;
    z.airplay_meta = null;
    z.position_ms = 0;

    res.sendStatus(200);
    broadcast(buildWsZoneChanged(z.index));
    broadcast({
      type: 'playback_error',
      zone: z.index,
      message: 'Failed to open stream',
      details: `"${url ?? ''}" is not a valid http(s) URL`,
      recoverable: false,
    });
    return;
  }

  z.source = 'url';
  z.playlist_index = null;
  z.track_index = null;
  z.position_ms = 0;
  z.playback = 'playing';
  z.airplay_meta = {
    title: 'Custom URL Stream',
    artist: url,
    album: 'Web Stream',
    cover_url: COVERS.midnight,
    duration_ms: 0,
    seekable: false,
  };

  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/play/playlist', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  // `index` is required, as on the real server. The `id` removed in 1.0 is ignored.
  const body = req.body || {};
  if (body.index === undefined || body.index === null) {
    return res.status(400).json({ error: '`index` is required' });
  }
  const plIdx = Number(body.index);
  const trackIdx = parseInt(body.track) || 0;
  const pl = Number.isInteger(plIdx) ? PLAYLISTS.find(p => p.index === plIdx) : undefined;
  if (pl) startPlaylist(z, pl, trackIdx);
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

function startPlaylist(z, pl, trackIdx) {
  z.source = pl.index === 0 ? 'radio' : 'subsonic_playlist';
  z.playlist_index = pl.index;
  z.track_index = trackIdx;
  z.position_ms = 0;
  z.playback = 'playing';
}

app.post('/api/v1/zones/:id/play/playlist/by-id', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const body = req.body || {};
  const pl = findPlaylistById(body.playlist_id);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  startPlaylist(z, pl, parseInt(body.track) || 0);
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:zoneId/play/playlist/:playlistId/track', (req, res) => {
  const z = zones[req.params.zoneId];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  const pl = findPlaylistByIndex(req.params.playlistId);
  if (pl) startPlaylist(z, pl, parseInt(req.body));
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

// Zone Playlist Navigation
app.get('/api/v1/zones/:id/playlist', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  if (z.playlist_index === null) return res.status(404).json({ error: 'No playlist active' });
  res.json(z.playlist_index);
});

app.get('/api/v1/zones/:id/playlist/by-id', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const pl = z.playlist_index === null ? undefined : PLAYLISTS.find(p => p.index === z.playlist_index);
  res.json(pl ? pl.playlist_id : '');
});

app.put('/api/v1/zones/:id/playlist/by-id', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const pl = findPlaylistById(req.body);
  if (!pl) return res.status(404).json({ error: 'Playlist not found' });
  z.playlist_index = pl.index;
  z.track_index = 0;
  z.position_ms = 0;
  z.source = pl.index === 0 ? 'radio' : 'subsonic_playlist';
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.put('/api/v1/zones/:id/playlist', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  const plId = parseInt(req.body);
  const pl = PLAYLISTS.find(p => p.index === plId);
  if (pl) {
    z.playlist_index = plId;
    z.track_index = 0;
    z.position_ms = 0;
    z.source = plId === 0 ? 'radio' : 'subsonic_playlist';
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/next/playlist', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  if (z.playlist_index !== null) {
    const nextId = (z.playlist_index + 1) % PLAYLISTS.length;
    z.playlist_index = nextId;
    z.track_index = 0;
    z.position_ms = 0;
    z.source = nextId === 0 ? 'radio' : 'subsonic_playlist';
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.post('/api/v1/zones/:id/previous/playlist', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  if (z.playlist_index !== null) {
    const prevId = z.playlist_index === 0 ? PLAYLISTS.length - 1 : z.playlist_index - 1;
    z.playlist_index = prevId;
    z.track_index = 0;
    z.position_ms = 0;
    z.source = prevId === 0 ? 'radio' : 'subsonic_playlist';
  }
  res.sendStatus(200);
  broadcast(buildWsZoneChanged(z.index));
});

app.get('/api/v1/zones/:id/playlist/info', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  if (z.playlist_index === null) {
    return res.json({ index: null, playlist_id: null, name: null, total: null, track_index: null, track_count: null });
  }
  const pl = PLAYLISTS.find(p => p.index === z.playlist_index);
  res.json({
    index: z.playlist_index,
    playlist_id: pl ? pl.playlist_id : null,
    name: pl ? pl.name : null,
    total: pl ? pl.tracks.length : null,
    track_index: z.track_index,
    track_count: pl ? pl.tracks.length : null,
  });
});

// Zone EQ
app.get('/api/v1/zones/:id/eq', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  res.json(z.eq);
});

app.put('/api/v1/zones/:id/eq', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  if (tooManyBands(req.body)) return res.status(400).json(BANDS_ERROR);
  z.eq.enabled = !!req.body.enabled;
  if (req.body.bands) z.eq.bands = req.body.bands;
  z.eq.preset = req.body.preset || null;
  res.json(z.eq);
  broadcast({
    type: 'zone_eq_changed',
    zone: z.index,
    enabled: z.eq.enabled,
    bands: z.eq.bands,
    preset: z.eq.preset,
  });
});

app.put('/api/v1/zones/:id/eq/:idx', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  const bandIdx = parseInt(req.params.idx);
  if (z.eq.bands[bandIdx]) {
    z.eq.bands[bandIdx] = req.body;
  }
  res.json(z.eq);
  broadcast({
    type: 'zone_eq_changed',
    zone: z.index,
    enabled: z.eq.enabled,
    bands: z.eq.bands,
    preset: z.eq.preset,
  });
});

app.post('/api/v1/zones/:id/eq/preset', (req, res) => {
  const z = zones[req.params.id];
  if (!z) return res.status(404).json({ error: 'Zone not found' });
  
  const preset = typeof req.body === 'string' ? req.body : (req.body.preset || Object.keys(req.body)[0] || 'flat');
  
  z.eq = mockEqConfig(true, preset);
  res.json(z.eq);
  broadcast({
    type: 'zone_eq_changed',
    zone: z.index,
    enabled: z.eq.enabled,
    bands: z.eq.bands,
    preset: z.eq.preset,
  });
});

// ── Clients REST API ──────────────────────────────────────────

app.get('/api/v1/clients', (req, res) => {
  res.json(Object.values(clients));
});

app.get('/api/v1/clients/count', (req, res) => res.json(Object.keys(clients).length));

app.get('/api/v1/clients/:id', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c);
});

// Client Volume
app.get('/api/v1/clients/:id/volume', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.volume);
});

app.put('/api/v1/clients/:id/volume', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  
  const v = req.body;
  if (typeof v === 'string') {
    if (v.startsWith('+')) {
      c.volume = Math.min(c.max_volume, c.volume + parseInt(v.slice(1)));
    } else if (v.startsWith('-')) {
      c.volume = Math.max(0, c.volume - parseInt(v.slice(1)));
    } else {
      c.volume = parseInt(v) || 0;
    }
  } else if (typeof v === 'number') {
    c.volume = Math.max(0, Math.min(c.max_volume, v));
  }
  
  res.json(c.volume);
  broadcast(buildWsClientStateChanged(c.index));
});

// Client Mute
app.get('/api/v1/clients/:id/mute', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.muted);
});

app.put('/api/v1/clients/:id/mute', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  c.muted = !!req.body;
  res.json(c.muted);
  broadcast(buildWsClientStateChanged(c.index));
});

app.post('/api/v1/clients/:id/mute/toggle', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  c.muted = !c.muted;
  res.sendStatus(200);
  broadcast(buildWsClientStateChanged(c.index));
});

// Client Latency
app.get('/api/v1/clients/:id/latency', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.latency);
});

app.put('/api/v1/clients/:id/latency', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  c.latency = parseInt(req.body) || 0;
  res.json(c.latency);
  broadcast(buildWsClientStateChanged(c.index));
});

// Client Zone Mapping
app.get('/api/v1/clients/:id/zone', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.zone_index);
});

app.put('/api/v1/clients/:id/zone', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  const zoneId = parseInt(req.body);
  if (!zones[zoneId]) {
    return res.status(404).json({ error: 'Zone not found' });
  }
  c.zone_index = zoneId;
  res.json(c.zone_index);
  broadcast(buildWsClientStateChanged(c.index));
});

// Client Name
app.get('/api/v1/clients/:id/name', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.name);
});

app.put('/api/v1/clients/:id/name', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  c.name = String(req.body);
  res.json(c.name);
  broadcast(buildWsClientStateChanged(c.index));
});

// Client Icon & Connected
app.get('/api/v1/clients/:id/icon', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.icon);
});

app.get('/api/v1/clients/:id/connected', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.connected);
});

// Client EQ
app.get('/api/v1/clients/:id/eq', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  res.json(c.eq);
});

app.put('/api/v1/clients/:id/eq', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  if (tooManyBands(req.body)) return res.status(400).json(BANDS_ERROR);
  c.eq.enabled = !!req.body.enabled;
  if (req.body.bands) c.eq.bands = req.body.bands;
  c.eq.preset = req.body.preset || null;
  res.json(c.eq);
  broadcast({ type: 'client_eq_changed', client: c.index, ...c.eq });
});

app.put('/api/v1/clients/:id/eq/:idx', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  const bandIdx = parseInt(req.params.idx);
  if (c.eq.bands[bandIdx]) {
    c.eq.bands[bandIdx] = req.body;
  }
  res.json(c.eq);
  broadcast({ type: 'client_eq_changed', client: c.index, ...c.eq });
});

app.post('/api/v1/clients/:id/eq/preset', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  
  const preset = typeof req.body === 'string' ? req.body : (req.body.preset || Object.keys(req.body)[0] || 'flat');
  c.eq = mockEqConfig(true, preset);
  res.json(c.eq);
  broadcast({ type: 'client_eq_changed', client: c.index, ...c.eq });
});

// Client Speaker Profiles
app.get('/api/v1/clients/:id/speaker', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  
  if (c.speaker && c.speaker !== 'Custom Profile') {
    res.json(mockEqConfig(c.eq ? c.eq.enabled : true, `spinorama:${c.speaker}`));
  } else {
    res.json(c.eq || mockEqConfig(false, 'flat'));
  }
});

app.put('/api/v1/clients/:id/speaker', (req, res) => {
  const c = clients[req.params.id];
  if (!c) return res.status(404).json({ error: 'Client not found' });
  
  if (req.body.speaker) {
    c.speaker = req.body.speaker;
    c.eq = mockEqConfig(true, `spinorama:${c.speaker}`);
  } else if (req.body.custom) {
    c.speaker = 'Custom Profile';
    c.eq = req.body.custom;
  } else {
    c.speaker = null;
    c.eq = mockEqConfig(false, 'flat');
  }
  res.json(c.eq);
  broadcast({ type: 'client_speaker_changed', client: c.index, ...c.eq });
});

// Speaker Profile lookup
app.get('/api/v1/speakers/:name/profile', (req, res) => {
  const name = req.params.name;
  res.json(mockEqConfig(true, `spinorama:${name}`));
});

// ── Routes the real server has and the demo answers from its seed data ──

const zoneOr404 = (req, res) => {
  const z = zones[req.params.id];
  if (!z) res.status(404).json({ error: 'Zone not found' });
  return z;
};
const metaOf = (z) => getTrackMetadata(z.index) ?? idleTrackMetadata(z);

app.get('/api/v1/zones/:id/track', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  if (z.track_index === null) return res.status(404).json({ error: 'No track playing' });
  res.json(z.track_index);
});
for (const field of ['title', 'artist', 'album']) {
  app.get(`/api/v1/zones/:id/track/${field}`, (req, res) => {
    const z = zoneOr404(req, res); if (!z) return;
    res.json(metaOf(z)[field]);
  });
}
app.get('/api/v1/zones/:id/track/duration', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(metaOf(z).duration_ms);
});
app.get('/api/v1/zones/:id/track/playing', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(z.playback === 'playing');
});
app.get('/api/v1/zones/:id/playlist/count', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(PLAYLISTS.length);
});
app.get('/api/v1/zones/:id/playlist/name', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(metaOf(z).playlist_name ?? '');
});
app.get('/api/v1/zones/:id/presence', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(z.presence);
});
app.get('/api/v1/zones/:id/presence/enable', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(z.presence_enabled);
});
app.get('/api/v1/zones/:id/presence/timeout', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(z.presence_timeout ?? 900);
});
app.get('/api/v1/zones/:id/presence/timer', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.json(z.presence_timer_active);
});
app.get('/api/v1/zones/:id/cover', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  // The demo's covers live on an image host or in the web UI's assets: redirect there.
  const cover = metaOf(z).cover_url;
  res.redirect(cover && /^(https?:|\/)/.test(cover) ? cover : '/assets/radio-cover.png');
});

// Presets as the real server lists them (the curves are the demo's).
app.get('/api/v1/eq/presets', (req, res) => {
  // The real server's order (snapdog/src/audio/eq.rs, preset_names).
  const order = ['flat', 'bass_boost', 'treble_boost', 'vocal', 'rock', 'jazz', 'classical', 'electronic', 'loudness', 'late_night'];
  res.json(order.filter((name) => PRESETS[name]).map((name) => ({ name, bands: PRESETS[name] })));
});

// Library search over the seed playlists: tracks, playlists and radio stations.
app.get('/api/v1/media/search', (req, res) => {
  const q = String(req.query.q ?? '').trim().toLowerCase();
  if (q.length < 2) return res.status(400).json({ error: 'The query needs at least two characters' });
  const kind = req.query.kind;
  const limit = Math.min(Math.max(parseInt(req.query.limit) || 20, 1), 100);
  const matches = (...texts) => texts.some((t) => String(t ?? '').toLowerCase().includes(q));
  const items = [];
  for (const pl of PLAYLISTS) {
    const plKind = pl.index === 0 ? 'radio' : 'playlist';
    if (pl.index !== 0 && (!kind || kind === 'playlist') && matches(pl.name)) {
      items.push({ kind: 'playlist', title: pl.name, subtitle: `${pl.tracks.length} tracks`, duration: 0, cover_art: pl.cover_art, playlist_id: pl.playlist_id, index: pl.index });
    }
    pl.tracks.forEach((t, idx) => {
      if (plKind === 'radio') {
        if ((!kind || kind === 'radio') && matches(t.title, t.album)) {
          items.push({ kind: 'radio', title: t.title, subtitle: t.album, duration: 0, cover_art: null, playlist_id: pl.playlist_id, index: pl.index, track: idx });
        }
      } else if ((!kind || kind === 'track') && matches(t.title, t.artist, t.album)) {
        items.push({ kind: 'track', title: t.title, subtitle: t.artist, duration: t.duration, cover_art: null, track_id: t.id });
      }
    });
  }
  res.json({ items: items.slice(0, limit), next_offset: null });
});

// Plays a seed track by its id, as `play/subsonic/{track_id}` does on the real server.
app.post('/api/v1/zones/:id/play/subsonic/:trackId', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  for (const pl of PLAYLISTS) {
    const idx = pl.tracks.findIndex((t) => t.id === req.params.trackId);
    if (idx >= 0 && pl.index !== 0) {
      Object.assign(z, { source: 'subsonic_playlist', playlist_index: pl.index, track_index: idx, position_ms: 0, playback: 'playing' });
      res.sendStatus(200);
      return broadcast(buildWsZoneChanged(z.index));
    }
  }
  res.status(404).json({ error: 'Track not found' });
});
app.post('/api/v1/zones/:id/play/subsonic/album/:albumId', (req, res) => {
  const z = zoneOr404(req, res); if (!z) return;
  res.status(404).json({ error: 'The demo has no albums' });
});

// The demo has no updater: it reports a current installation.
const updateStatus = {
  state: 'idle', currentVersion: versionInfo.version, availableVersion: null,
  updateAvailable: false, lastError: null, updateMode: 'manual',
  maintenanceTime: '03:00', timezone: 'UTC', progress: null,
};
app.get('/api/v1/system/updates', (req, res) => res.json(updateStatus));
app.post('/api/v1/system/updates/check', (req, res) => res.json(updateStatus));
app.post('/api/v1/system/updates/apply', (req, res) => res.json(updateStatus));
app.post('/api/v1/system/updates/config', (req, res) => res.json(updateStatus));
app.get('/api/v1/system/listeners', (req, res) => res.json([
  { service: 'HTTP API and web interface', protocol: 'tcp', address: '0.0.0.0', port: 5555, backend: 'axum', bind_support: 'full', note: 'Follows the bind setting.' },
]));

// Fallback: Catch-all for Next.js routing (client-side routing)
app.get('/*splat', (req, res, next) => {
  if (req.path.startsWith('/api/') || req.path === '/health' || req.path.startsWith('/health/')) {
    return next();
  }
  res.sendFile(path.join(__dirname, 'public', 'index.html'));
});

// An unknown API route answers like the real server, with an ErrorBody.
app.use('/api', (req, res) => res.status(404).json({ error: `No route ${req.method} ${req.path}` }));

// ── WebSocket Handler ─────────────────────────────────────────

wss.on('connection', (ws, req) => {
  // Like the real server, nothing is sent on connect: the client reads the state over REST.

  ws.on('message', (message) => {
    try {
      const data = JSON.parse(message);
      if (data.action && data.zone) {
        console.log(`WS Command Received for zone ${data.zone}: ${data.action}`);
      }
    } catch (e) {
      /* ignore */
    }
  });
});

// HTTP Upgrade to WebSocket
server.on('upgrade', (request, socket, head) => {
  const pathname = new URL(request.url, `http://${request.headers.host}`).pathname;
  if (pathname === '/ws') {
    wss.handleUpgrade(request, socket, head, (ws) => {
      wss.emit('connection', ws, request);
    });
  } else {
    socket.destroy();
  }
});

// Start Server
const PORT = process.env.PORT ?? 5555;
server.listen(PORT, () => {
  console.log(`SnapDog Demo Backend listening on port ${server.address().port}`);
});
