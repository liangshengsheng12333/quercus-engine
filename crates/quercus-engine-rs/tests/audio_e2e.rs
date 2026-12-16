#![cfg(any(feature = "engine-rlib", feature = "engine-cdylib"))]

use quercus_engine_rs::audio::SampleFormat;
use quercus_engine_rs::codec::{Codec, EncoderSession, EncodingParams as CodecParams, Format};
use quercus_engine_rs::edit::EditCommand;
use quercus_engine_rs::editor::{EditorSession, TrackKind};
use quercus_engine_rs::node::{NodeId, Project};
use quercus_engine_rs::preview::PreviewSession;
use quercus_engine_rs::preview_audio::AudioBlock;
use quercus_engine_rs::render::{RenderBackend, manager_init, manager_is_initialized};
use quercus_engine_rs::task::{EncodingParams, TaskState, export, render_audio};
use quercus_engine_rs::types::{Rational, TimeRange};
use std::env;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Mutex;

const AUDIO_VOLUME_ID: &str = "org.olivevideoeditor.Olive.volume";
const AUDIO_PAN_ID: &str = "org.olivevideoeditor.Olive.pan";
const AUDIO_LIMITER_ID: &str = "org.olivevideoeditor.Olive.limiter";
const AUDIO_DUCKING_ID: &str = "org.olivevideoeditor.Olive.ducking";

static SERIAL: Mutex<()> = Mutex::new(());

struct TempFile(PathBuf);

impl Drop for TempFile {
	fn drop(&mut self) {
		let _ = fs::remove_file(&self.0);
	}
}

fn temp_path(tag: &str, ext: &str) -> TempFile {
	TempFile(env::temp_dir().join(format!(
		"quercussdk_audio_e2e_{tag}_{}.{ext}",
		process::id()
	)))
}

fn init_render() {
	if !manager_init(RenderBackend::Threads) {
		assert!(manager_is_initialized());
	}
}

fn one_sec() -> TimeRange {
	TimeRange::new(Rational::new(0, 1), Rational::new(1, 1))
}

fn write_wav_fixture(
	tag: &str,
	sample_rate: i32,
	channel_layout: u64,
	freq_hz: f32,
	amp: f32,
) -> TempFile {
	let file = temp_path(tag, "wav");
	let channels = channel_layout.count_ones().max(1) as usize;
	let mut params = CodecParams::new();
	params
		.set_filename(file.0.to_str().expect("utf-8 temp path"))
		.expect("set wav filename");
	params.format = Format::WAV as i32;
	params.audio_enabled = 1;
	params.audio_codec = Codec::PCM as i32;
	params.audio_sample_rate = sample_rate;
	params.audio_channel_layout = channel_layout;
	params.audio_sample_format = SampleFormat::F32 as i32;

	let session = EncoderSession::create(&params).expect("create wav encoder");
	session.open().expect("open wav encoder");
	let mut samples = Vec::with_capacity(sample_rate as usize * channels);
	for frame in 0..sample_rate as usize {
		let v = (frame as f32 * freq_hz * TAU / sample_rate as f32).sin() * amp;
		for _ in 0..channels {
			samples.push(v);
		}
	}
	session
		.write_audio(&samples, sample_rate)
		.expect("write wav samples");
	session.flush().expect("flush wav encoder");
	session.close().expect("close wav encoder");
	file
}

fn setup_audio_sequence(name: &str, media_path: &Path) -> (EditorSession, NodeId, NodeId) {
	let session = EditorSession::new().expect("editor session");
	let sequence = session.create_sequence(name).expect("create sequence");
	let fps = session
		.snapshot()
		.sequences
		.into_iter()
		.find(|s| s.id == sequence)
		.map(|s| s.frame_rate)
		.unwrap_or(Rational::new(25, 1));
	let one_sec_ticks = (fps.num as f64 / fps.den.max(1) as f64).round().max(1.0) as i64;
	let footage = session
		.project()
		.import_footage(media_path.to_str().expect("utf-8 media path"))
		.expect("import audio footage");
	let clip = session
		.execute(EditCommand::PlaceFootageClip {
			footage,
			kind: TrackKind::Audio,
			track_index: 0,
			in_ts: 0,
			out_ts: one_sec_ticks,
			media_in_ts: 0,
		})
		.expect("place audio clip")
		.primary
		.expect("placed clip id");
	(session, sequence, clip)
}

fn export_audio_only(
	project: &Project,
	sequence: NodeId,
	out_path: &Path,
	format: Format,
	codec: Codec,
	sample_rate: i32,
	channel_layout: u64,
	audio_bit_rate: i64,
) {
	let params = EncodingParams {
		format: format as i32,
		video_enabled: false,
		audio_enabled: true,
		audio_codec: codec as i32,
		audio_sample_rate: sample_rate,
		audio_channel_layout: channel_layout,
		audio_bit_rate,
		export_length_num: 1,
		export_length_den: 1,
		..EncodingParams::default()
	};
	let task = export(
		project,
		sequence,
		out_path.to_str().expect("utf-8 export path"),
		&params,
	)
	.expect("start audio export task");
	assert!(task.wait(), "audio export failed: {}", task.error());
	assert_eq!(task.state(), TaskState::Succeeded);
	let size = fs::metadata(out_path).expect("export file metadata").len();
	assert!(size > 0, "exported audio file must not be empty");
}

fn render_sequence_block(
	project: &Project,
	sequence: NodeId,
	rate: i32,
	layout: u64,
) -> AudioBlock {
	let task = render_audio(project, sequence, one_sec(), rate, layout).expect("render_audio");
	assert!(task.wait(), "render_audio failed: {}", task.error());
	task.take_audio().expect("take rendered audio")
}

fn decode_audio_file(path: &Path, rate: i32, layout: u64) -> AudioBlock {
	let project = Project::new();
	let footage = project
		.import_footage(path.to_str().expect("utf-8 decode path"))
		.expect("import exported audio file");
	let task =
		render_audio(&project, footage, one_sec(), rate, layout).expect("decode render_audio");
	assert!(task.wait(), "decode failed: {}", task.error());
	task.take_audio().expect("take decoded audio")
}

fn export_and_decode_wav(
	project: &Project,
	sequence: NodeId,
	tag: &str,
	rate: i32,
	layout: u64,
) -> AudioBlock {
	let wav = temp_path(tag, "wav");
	export_audio_only(
		project,
		sequence,
		&wav.0,
		Format::WAV,
		Codec::PCM,
		rate,
		layout,
		0,
	);
	decode_audio_file(&wav.0, rate, layout)
}

fn frame_range(rate: i32, start_s: f64, end_s: f64) -> (usize, usize) {
	(
		(start_s * rate as f64).round() as usize,
		(end_s * rate as f64).round() as usize,
	)
}

fn channel_rms(
	samples: &[f32],
	channels: usize,
	ch: usize,
	start_frame: usize,
	end_frame: usize,
) -> f32 {
	let total_frames = samples.len() / channels.max(1);
	let start = start_frame.min(total_frames);
	let end = end_frame.min(total_frames);
	let count = end.saturating_sub(start).max(1) as f64;
	let sum_sq: f64 = (start..end)
		.map(|f| {
			let s = samples[f * channels + ch] as f64;
			s * s
		})
		.sum();
	(sum_sq / count).sqrt() as f32
}

fn channel_peak(
	samples: &[f32],
	channels: usize,
	ch: usize,
	start_frame: usize,
	end_frame: usize,
) -> f32 {
	let total_frames = samples.len() / channels.max(1);
	let start = start_frame.min(total_frames);
	let end = end_frame.min(total_frames);
	(start..end).fold(0.0f32, |acc, f| acc.max(samples[f * channels + ch].abs()))
}

fn max_step_delta(
	samples: &[f32],
	channels: usize,
	ch: usize,
	start_frame: usize,
	end_frame: usize,
) -> f32 {
	let total_frames = samples.len() / channels.max(1);
	let start = start_frame.min(total_frames);
	let end = end_frame.min(total_frames);
	if end <= start + 1 {
		return 0.0;
	}
	let mut max_delta = 0.0f32;
	let mut prev = samples[start * channels + ch];
	for f in (start + 1)..end {
		let cur = samples[f * channels + ch];
		max_delta = max_delta.max((cur - prev).abs());
		prev = cur;
	}
	max_delta
}

fn db_diff(a: f32, b: f32) -> f32 {
	20.0 * (a / b).log10()
}

#[test]
fn volume_half_reduces_exported_peak_and_rms_by_6db() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let src = write_wav_fixture("vol_src", 48_000, 0x3, 440.0, 0.5);
	let (session, sequence, clip) = setup_audio_sequence("Volume6dB", &src.0);

	let base = export_and_decode_wav(&session.project(), sequence, "vol_base", 48_000, 0x3);
	let base_samples = base.samples();

	assert!(session.add_clip_audio_effect(clip, AUDIO_VOLUME_ID, 0));
	assert!(session.set_clip_audio_effect_param(clip, 0, "volume_in", 0.5));

	let scaled = export_and_decode_wav(&session.project(), sequence, "vol_half", 48_000, 0x3);
	let scaled_samples = scaled.samples();

	let expected_db = 20.0 * 0.5f32.log10(); // -6.0206 dB
	for ch in 0..2 {
		let base_peak = channel_peak(&base_samples, 2, ch, 0, 48_000);
		let scaled_peak = channel_peak(&scaled_samples, 2, ch, 0, 48_000);
		let base_rms = channel_rms(&base_samples, 2, ch, 0, 48_000);
		let scaled_rms = channel_rms(&scaled_samples, 2, ch, 0, 48_000);
		let peak_db = db_diff(scaled_peak, base_peak);
		let rms_db = db_diff(scaled_rms, base_rms);
		assert!(
			(peak_db - expected_db).abs() < 0.15,
			"ch{ch} peak drop {peak_db:.3} dB != {expected_db:.3} dB"
		);
		assert!(
			(rms_db - expected_db).abs() < 0.15,
			"ch{ch} rms drop {rms_db:.3} dB != {expected_db:.3} dB"
		);
	}
}

#[test]
fn pan_hard_left_and_right_isolate_channels_in_export() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let src = write_wav_fixture("pan_src", 48_000, 0x3, 440.0, 0.5);
	let (session, sequence, clip) = setup_audio_sequence("PanIsolation", &src.0);

	assert!(session.set_clip_pan(clip, -1.0));
	let left =
		export_and_decode_wav(&session.project(), sequence, "pan_left", 48_000, 0x3).samples();
	let expected_rms = 0.5 / 2.0f32.sqrt();
	assert!((channel_rms(&left, 2, 0, 0, 48_000) - expected_rms).abs() < 0.02);
	assert!(channel_peak(&left, 2, 1, 0, 48_000) < 1e-3);

	assert!(session.set_clip_pan(clip, 1.0));
	let right =
		export_and_decode_wav(&session.project(), sequence, "pan_right", 48_000, 0x3).samples();
	assert!(channel_peak(&right, 2, 0, 0, 48_000) < 1e-3);
	assert!((channel_rms(&right, 2, 1, 0, 48_000) - expected_rms).abs() < 0.02);
}

#[test]
fn fade_in_and_fade_out_produce_expected_boundary_ramps() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let src = write_wav_fixture("fade_src", 48_000, 0x3, 440.0, 0.5);
	let (session, sequence, clip) = setup_audio_sequence("FadeRamp", &src.0);
	assert!(session.set_clip_fade(clip, Rational::new(1, 4), Rational::new(1, 4)));

	let samples =
		export_and_decode_wav(&session.project(), sequence, "fade_out", 48_000, 0x3).samples();

	let (s0, e0) = frame_range(48_000, 0.0, 0.005);
	let (s1, e1) = frame_range(48_000, 0.05, 0.10);
	let (s2, e2) = frame_range(48_000, 0.15, 0.20);
	let (sm, em) = frame_range(48_000, 0.35, 0.65);
	let (s3, e3) = frame_range(48_000, 0.80, 0.85);
	let (s4, e4) = frame_range(48_000, 0.90, 0.95);
	let (sf, ef) = frame_range(48_000, 0.995, 1.0);

	assert!(channel_peak(&samples, 2, 0, s0, e0) < 0.03);
	let r1 = channel_rms(&samples, 2, 0, s1, e1);
	let r2 = channel_rms(&samples, 2, 0, s2, e2);
	let rm = channel_rms(&samples, 2, 0, sm, em);
	let r3 = channel_rms(&samples, 2, 0, s3, e3);
	let r4 = channel_rms(&samples, 2, 0, s4, e4);
	assert!(
		r1 < r2 && r2 < rm,
		"fade-in must ramp up: {r1} < {r2} < {rm}"
	);
	assert!(
		db_diff(rm, 0.5 / 2.0f32.sqrt()).abs() < 0.2,
		"steady middle RMS must match unattenuated source: {rm}"
	);
	assert!(
		rm > r3 && r3 > r4,
		"fade-out must ramp down: {rm} > {r3} > {r4}"
	);
	assert!(channel_peak(&samples, 2, 0, sf, ef) < 0.03);
}

#[test]
fn effect_chain_ordering_is_respected_end_to_end() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let src = write_wav_fixture("order_src", 48_000, 0x3, 440.0, 0.5);

	// Part A: Volume -> Pan vs Pan -> Volume chain persistence and output.
	for (tag, first, first_param, first_val, second, second_param, second_val) in [
		(
			"vol_pan",
			AUDIO_VOLUME_ID,
			"volume_in",
			0.5,
			AUDIO_PAN_ID,
			"panning_in",
			0.5,
		),
		(
			"pan_vol",
			AUDIO_PAN_ID,
			"panning_in",
			0.5,
			AUDIO_VOLUME_ID,
			"volume_in",
			0.5,
		),
	] {
		let (session, sequence, clip) = setup_audio_sequence(tag, &src.0);
		assert!(session.add_clip_audio_effect(clip, first, 0));
		assert!(session.set_clip_audio_effect_param(clip, 0, first_param, first_val));
		assert!(session.add_clip_audio_effect(clip, second, 1));
		assert!(session.set_clip_audio_effect_param(clip, 1, second_param, second_val));
		let state = session.clip_audio(clip).expect("clip audio");
		assert_eq!(state.effects[0].type_id, first);
		assert_eq!(state.effects[1].type_id, second);

		let samples =
			export_and_decode_wav(&session.project(), sequence, tag, 48_000, 0x3).samples();
		let peak_l = channel_peak(&samples, 2, 0, 0, 48_000);
		let peak_r = channel_peak(&samples, 2, 1, 0, 48_000);
		assert!((peak_l - 0.125).abs() < 0.01, "{tag} L peak {peak_l}");
		assert!((peak_r - 0.25).abs() < 0.01, "{tag} R peak {peak_r}");
	}

	// Part B: non-commutative ordering (Volume -> Limiter vs Limiter -> Volume).
	let (s_lim_last, seq_a, clip_a) = setup_audio_sequence("vol_then_lim", &src.0);
	assert!(s_lim_last.add_clip_audio_effect(clip_a, AUDIO_VOLUME_ID, 0));
	assert!(s_lim_last.set_clip_audio_effect_param(clip_a, 0, "volume_in", 2.0));
	assert!(s_lim_last.add_clip_audio_effect(clip_a, AUDIO_LIMITER_ID, 1));
	assert!(s_lim_last.set_clip_audio_effect_param(clip_a, 1, "ceiling_db", -12.0));
	let samples_a =
		export_and_decode_wav(&s_lim_last.project(), seq_a, "vol_then_lim", 48_000, 0x3).samples();
	let peak_a = channel_peak(&samples_a, 2, 0, 0, 48_000);
	let ceiling = 10f32.powf(-12.0 / 20.0);
	assert!(
		peak_a <= ceiling + 0.01,
		"Volume -> Limiter must stay under ceiling {ceiling:.3}, got {peak_a:.3}"
	);

	let (s_vol_last, seq_b, clip_b) = setup_audio_sequence("lim_then_vol", &src.0);
	assert!(s_vol_last.add_clip_audio_effect(clip_b, AUDIO_LIMITER_ID, 0));
	assert!(s_vol_last.set_clip_audio_effect_param(clip_b, 0, "ceiling_db", -12.0));
	assert!(s_vol_last.add_clip_audio_effect(clip_b, AUDIO_VOLUME_ID, 1));
	assert!(s_vol_last.set_clip_audio_effect_param(clip_b, 1, "volume_in", 2.0));
	let samples_b =
		export_and_decode_wav(&s_vol_last.project(), seq_b, "lim_then_vol", 48_000, 0x3).samples();
	let peak_b = channel_peak(&samples_b, 2, 0, 0, 48_000);
	assert!(
		peak_b > 0.45,
		"Limiter -> Volume must apply post-limiter gain above ceiling, got {peak_b:.3}"
	);
}

#[test]
fn sample_rate_and_channel_layout_conversions_preserve_frames_and_energy() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let sine_rms = 0.5 / 2.0f32.sqrt();
	let cases = [
		(
			"48s_to_44s",
			48_000,
			0x3u64,
			44_100,
			0x3u64,
			sine_rms,
			false,
		),
		(
			"44s_to_48s",
			44_100,
			0x3u64,
			48_000,
			0x3u64,
			sine_rms,
			false,
		),
		// FFmpeg swr downmixes correlated stereo at 1/sqrt(2) per channel (M RMS = 0.5).
		("48s_to_48m", 48_000, 0x3u64, 48_000, 0x4u64, 0.5f32, false),
		// FFmpeg swr upmixes mono to stereo at -3 dB per channel (L^2 + R^2 = M^2).
		(
			"48m_to_48s",
			48_000,
			0x4u64,
			48_000,
			0x3u64,
			sine_rms / 2.0f32.sqrt(),
			true,
		),
	];

	for (tag, src_rate, src_layout, dst_rate, dst_layout, expected_rms, check_lr_equal) in cases {
		let src = write_wav_fixture(tag, src_rate, src_layout, 440.0, 0.5);
		let (session, sequence, _) = setup_audio_sequence(tag, &src.0);
		let dst_channels = dst_layout.count_ones() as usize;

		let rendered = render_sequence_block(&session.project(), sequence, dst_rate, dst_layout);
		assert_eq!(rendered.info().sample_rate, dst_rate);
		assert_eq!(rendered.info().channel_count, dst_channels as i32);
		assert_eq!(rendered.frame_count(), dst_rate as usize);

		let decoded = export_and_decode_wav(
			&session.project(),
			sequence,
			&format!("{tag}_out"),
			dst_rate,
			dst_layout,
		);
		assert_eq!(decoded.info().sample_rate, dst_rate);
		assert_eq!(decoded.info().channel_count, dst_channels as i32);
		assert_eq!(decoded.frame_count(), dst_rate as usize);

		for block_samples in [rendered.samples(), decoded.samples()] {
			assert!(
				block_samples
					.iter()
					.all(|s| s.is_finite() && s.abs() <= 1.0),
				"{tag}: invalid or clipped sample"
			);
			let (ss, se) = frame_range(dst_rate, 0.1, 0.9);
			let (gs, ge) = frame_range(dst_rate, 0.05, 0.95);
			for ch in 0..dst_channels {
				let rms = channel_rms(&block_samples, dst_channels, ch, ss, se);
				assert!(
					db_diff(rms, expected_rms).abs() < 0.5,
					"{tag} ch{ch}: rms {rms:.4} differs from expected {expected_rms:.4}"
				);
				let delta = max_step_delta(&block_samples, dst_channels, ch, gs, ge);
				assert!(delta < 0.15, "{tag} ch{ch}: discontinuity step {delta}");
			}
			if check_lr_equal {
				let max_diff = (0..dst_rate as usize)
					.map(|f| (block_samples[f * 2] - block_samples[f * 2 + 1]).abs())
					.fold(0.0f32, f32::max);
				assert!(max_diff < 1e-3, "{tag}: mono upmix L/R diff {max_diff}");
			}
		}
	}
}

#[test]
fn preview_render_audio_and_wav_m4a_exports_match_and_unknown_effect_bypasses() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let src = write_wav_fixture("parity_src", 48_000, 0x3, 440.0, 0.5);
	let (session, sequence, clip) = setup_audio_sequence("Parity", &src.0);
	assert!(session.set_clip_gain(clip, 0.8));
	assert!(session.set_clip_pan(clip, -0.5));
	assert!(session.add_audio_bus_effect(AUDIO_VOLUME_ID, 0));
	assert!(session.set_audio_bus_effect_param(0, "volume_in", 0.75));

	let preview_session = EditorSession::from_project(session.project()).expect("preview session");
	let program =
		PreviewSession::program(preview_session, sequence, (16, 16)).expect("program preview");
	let preview_req = program.request_audio(1.0).expect("request preview audio");
	assert!(preview_req.wait(), "preview audio wait");
	let preview_samples = preview_req.take().expect("take preview").block.samples();

	let rendered = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let render_samples = rendered.samples();
	assert_eq!(preview_samples.len(), render_samples.len());
	let max_preview_diff = preview_samples
		.iter()
		.zip(&render_samples)
		.map(|(a, b)| (a - b).abs())
		.fold(0.0f32, f32::max);
	assert!(
		max_preview_diff < 1e-6,
		"preview_audio and task::render_audio diverged by {max_preview_diff}"
	);

	let wav_samples =
		export_and_decode_wav(&session.project(), sequence, "parity_wav", 48_000, 0x3).samples();
	let max_wav_diff = render_samples
		.iter()
		.zip(&wav_samples)
		.map(|(a, b)| (a - b).abs())
		.fold(0.0f32, f32::max);
	assert!(
		max_wav_diff < 1e-3,
		"WAV export diverged from render_audio by {max_wav_diff}"
	);
	for ch in 0..2 {
		let r_rms = channel_rms(&render_samples, 2, ch, 0, 48_000);
		let w_rms = channel_rms(&wav_samples, 2, ch, 0, 48_000);
		assert!(db_diff(w_rms, r_rms).abs() < 0.05);
	}

	let m4a = temp_path("parity_m4a", "m4a");
	export_audio_only(
		&session.project(),
		sequence,
		&m4a.0,
		Format::MPEG4Audio,
		Codec::AAC,
		48_000,
		0x3,
		192_000,
	);
	let m4a_samples = decode_audio_file(&m4a.0, 48_000, 0x3).samples();
	let (ms, me) = frame_range(48_000, 0.15, 0.85);
	for ch in 0..2 {
		let r_rms = channel_rms(&render_samples, 2, ch, ms, me);
		let m_rms = channel_rms(&m4a_samples, 2, ch, ms, me);
		let r_peak = channel_peak(&render_samples, 2, ch, ms, me);
		let m_peak = channel_peak(&m4a_samples, 2, ch, ms, me);
		assert!(
			db_diff(m_rms, r_rms).abs() < 0.5,
			"M4A ch{ch} steady RMS {m_rms:.4} vs {r_rms:.4}"
		);
		assert!(
			(m_peak - r_peak).abs() < 0.08,
			"M4A ch{ch} steady peak {m_peak:.4} vs {r_peak:.4}"
		);
	}

	// Unknown effect must bypass safely without changing the output across preview/render/export.
	assert!(session.add_clip_audio_effect(clip, "com.example.unknown-audio-e2e", 0));

	let preview_req_u = program.request_audio(1.0).expect("preview with unknown");
	assert!(preview_req_u.wait());
	let preview_u = preview_req_u
		.take()
		.expect("take preview unknown")
		.block
		.samples();
	let render_u = render_sequence_block(&session.project(), sequence, 48_000, 0x3).samples();
	let wav_u = export_and_decode_wav(&session.project(), sequence, "parity_unknown", 48_000, 0x3)
		.samples();

	let diff_preview_u = preview_u
		.iter()
		.zip(&render_samples)
		.map(|(a, b)| (a - b).abs())
		.fold(0.0f32, f32::max);
	let diff_render_u = render_u
		.iter()
		.zip(&render_samples)
		.map(|(a, b)| (a - b).abs())
		.fold(0.0f32, f32::max);
	let diff_wav_u = wav_u
		.iter()
		.zip(&render_samples)
		.map(|(a, b)| (a - b).abs())
		.fold(0.0f32, f32::max);
	assert!(diff_preview_u < 1e-6);
	assert!(diff_render_u < 1e-6);
	assert!(diff_wav_u < 1e-3);
}

#[test]
fn loudness_normalization_targets_lufs_guards_peak_and_roundtrips_undo() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	// Silence and invalid inputs fail cleanly without mutating the bus or undo stack.
	let empty_session = EditorSession::new().expect("empty session");
	let _empty_seq = empty_session.create_sequence("Silence").expect("empty seq");
	quercus_engine_rs::node::undo_clear();
	let baseline_undo = quercus_engine_rs::node::undo_count();
	assert_eq!(
		empty_session.normalize_loudness(one_sec(), -14.0, Some(-1.0)),
		None
	);
	assert_eq!(
		empty_session.normalize_loudness(one_sec(), f64::NAN, Some(-1.0)),
		None
	);
	assert_eq!(
		empty_session.normalize_loudness(one_sec(), -14.0, Some(f64::INFINITY)),
		None
	);
	assert!(empty_session.audio_bus_effects().is_empty());
	assert_eq!(quercus_engine_rs::node::undo_count(), baseline_undo);

	// Sequence normalization: quiet 1 kHz sine -> -14 LUFS, then re-normalize to -23 LUFS.
	let quiet = write_wav_fixture("norm_quiet", 48_000, 0x3, 1_000.0, 0.1);
	let (session, sequence, clip) = setup_audio_sequence("NormalizeSeq", &quiet.0);
	quercus_engine_rs::node::undo_clear();

	let before = session.measure_loudness(one_sec()).expect("before");
	assert!(before.integrated_lufs < -18.0);

	assert_eq!(
		session.normalize_loudness(one_sec(), f64::NAN, None),
		None,
		"non-finite target must be rejected"
	);
	assert_eq!(
		session.normalize_loudness(one_sec(), -14.0, Some(f64::NAN)),
		None,
		"non-finite ceiling must be rejected"
	);

	let norm_14 = session
		.normalize_loudness(one_sec(), -14.0, Some(-1.0))
		.expect("normalize to -14 LUFS");
	assert!(!norm_14.peak_clamped);
	assert!(norm_14.applied);
	assert!((norm_14.measured_lufs - before.integrated_lufs).abs() < 1e-6);
	assert!(norm_14.gain_db > 0.0);
	assert_eq!(session.audio_bus_effects().len(), 1);

	let after_14 = session.measure_loudness(one_sec()).expect("after -14");
	assert!(
		(after_14.integrated_lufs - (-14.0)).abs() < 0.2,
		"expected ~-14 LUFS, got {}",
		after_14.integrated_lufs
	);
	assert!(after_14.peak_dbfs <= -1.0 + 0.1);

	// Re-normalizing to -23 LUFS updates the trailing Volume in place.
	let norm_23 = session
		.normalize_loudness(one_sec(), -23.0, Some(-1.0))
		.expect("normalize to -23 LUFS");
	assert!(!norm_23.peak_clamped);
	assert!(norm_23.gain_db < 0.0);
	assert_eq!(session.audio_bus_effects().len(), 1);
	let after_23 = session.measure_loudness(one_sec()).expect("after -23");
	assert!(
		(after_23.integrated_lufs - (-23.0)).abs() < 0.2,
		"expected ~-23 LUFS, got {}",
		after_23.integrated_lufs
	);

	// Undo/redo round-trip for sequence normalization (before decode_audio_file
	// pushes an unrelated Import Footage row onto the global undo stack).
	assert!(quercus_engine_rs::node::undo());
	let undone_14 = session.measure_loudness(one_sec()).expect("undone to -14");
	assert!((undone_14.integrated_lufs - (-14.0)).abs() < 0.2);

	assert!(quercus_engine_rs::node::undo());
	assert!(session.audio_bus_effects().is_empty());
	let undone_orig = session.measure_loudness(one_sec()).expect("undone to orig");
	assert!((undone_orig.integrated_lufs - before.integrated_lufs).abs() < 0.1);

	assert!(quercus_engine_rs::node::redo());
	let redone_14 = session.measure_loudness(one_sec()).expect("redone to -14");
	assert!((redone_14.integrated_lufs - (-14.0)).abs() < 0.2);

	// Two-pass export inherits the normalized master bus automatically.
	let exported =
		export_and_decode_wav(&session.project(), sequence, "norm_14_wav", 48_000, 0x3).samples();
	let expected_amp = (0.1 * norm_14.linear_gain) as f32;
	let exported_peak = channel_peak(&exported, 2, 0, 4_800, 43_200);
	assert!(
		(exported_peak - expected_amp).abs() < 0.02,
		"exported peak {exported_peak:.4} != expected {expected_amp:.4}"
	);

	// Clear the master bus before testing true-peak ceiling clamping.
	assert!(session.remove_audio_bus_effect(0));
	assert!(session.audio_bus_effects().is_empty());
	quercus_engine_rs::node::undo_clear();

	// True-peak ceiling clamping: pushing toward 0 LUFS with -6 dBFS ceiling clamps boost.
	let clamped = session
		.normalize_loudness(one_sec(), 0.0, Some(-6.0))
		.expect("peak-clamped normalize");
	assert!(clamped.peak_clamped);
	let after_clamped = session.measure_loudness(one_sec()).expect("after clamped");
	assert!(
		after_clamped.peak_dbfs <= -6.0 + 0.2,
		"expected true peak <= -6 dBFS, got {}",
		after_clamped.peak_dbfs
	);
	assert!(quercus_engine_rs::node::undo());

	// Clip-level loudness normalization updates clip gain and round-trips undo/redo.
	assert_eq!(
		session.normalize_clip_loudness(clip, f64::NEG_INFINITY, None),
		None
	);
	let clip_norm = session
		.normalize_clip_loudness(clip, -14.0, Some(-1.0))
		.expect("normalize clip to -14 LUFS");
	assert!(!clip_norm.peak_clamped);
	assert!(clip_norm.applied);
	let normalized_gain = session.clip_audio(clip).expect("clip audio").gain;
	assert!((normalized_gain - clip_norm.linear_gain).abs() < 1e-6);
	let after_clip = session
		.measure_loudness(one_sec())
		.expect("after clip norm");
	assert!(
		(after_clip.integrated_lufs - (-14.0)).abs() < 0.2,
		"expected clip norm ~-14 LUFS, got {}",
		after_clip.integrated_lufs
	);

	assert!(quercus_engine_rs::node::undo());
	assert!((session.clip_audio(clip).expect("clip undo").gain - 1.0).abs() < 1e-9);
	assert!(quercus_engine_rs::node::redo());
	assert!((session.clip_audio(clip).expect("clip redo").gain - normalized_gain).abs() < 1e-9);
}

#[test]
fn loudness_normalization_regression_overloaded_mix_nonlinear_effects_and_noop() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	// 1. Overloaded mix (two in-phase 0.8 tracks summing to 1.6 > 1.0) must measure
	//    unclipped post-bus peak so peak-ceiling protection stays accurate.
	let hot = write_wav_fixture("norm_hot", 48_000, 0x3, 1_000.0, 0.8);
	let (session, _seq, clip0) = setup_audio_sequence("OverloadedMix", &hot.0);
	let footage2 = session
		.project()
		.import_footage(hot.0.to_str().expect("utf-8 hot path"))
		.expect("import second hot track");
	let fps = session
		.snapshot()
		.sequences
		.first()
		.map(|s| s.frame_rate)
		.unwrap_or(Rational::new(25, 1));
	let one_sec_ticks = (fps.num as f64 / fps.den.max(1) as f64).round().max(1.0) as i64;
	let _clip1 = session
		.execute(EditCommand::PlaceFootageClip {
			footage: footage2,
			kind: TrackKind::Audio,
			track_index: 1,
			in_ts: 0,
			out_ts: one_sec_ticks,
			media_in_ts: 0,
		})
		.expect("place second hot clip")
		.primary
		.expect("second clip id");
	quercus_engine_rs::node::undo_clear();

	let overloaded = session
		.normalize_loudness(one_sec(), -2.0, Some(-6.0))
		.expect("normalize overloaded mix");
	assert!(overloaded.applied);
	assert!(overloaded.peak_clamped);
	// True peak of amplitude 1.6 is ~+4.08 dBFS (> 0 dBFS), proving unclipped measurement.
	assert!(
		overloaded.measured_peak_dbfs > 3.5,
		"expected unclipped measured peak > 3.5 dBFS, got {}",
		overloaded.measured_peak_dbfs
	);
	let after_overloaded = session
		.measure_loudness(one_sec())
		.expect("after overloaded");
	assert!(
		after_overloaded.peak_dbfs <= -6.0 + 0.2,
		"expected post-normalization peak <= -6 dBFS, got {}",
		after_overloaded.peak_dbfs
	);

	// 2. f32 underflow / overflow targets (including scaled sample peak overflow) are rejected cleanly.
	let undo_before = quercus_engine_rs::node::undo_count();
	assert_eq!(session.normalize_loudness(one_sec(), -950.0, None), None);
	assert_eq!(session.normalize_loudness(one_sec(), 800.0, None), None);
	assert_eq!(session.normalize_clip_loudness(clip0, -950.0, None), None);
	assert_eq!(quercus_engine_rs::node::undo_count(), undo_before);

	// 3. No-op normalization returns applied == false and pushes 0 undo rows.
	let exact_target = session
		.measure_loudness(one_sec())
		.expect("exact measure")
		.integrated_lufs;
	let noop_seq = session
		.normalize_loudness(one_sec(), exact_target, None)
		.expect("unity no-op");
	assert!(!noop_seq.applied);
	assert_eq!(noop_seq.gain_db, 0.0);
	assert_eq!(noop_seq.linear_gain, 1.0);
	assert_eq!(quercus_engine_rs::node::undo_count(), undo_before);

	// 4. Clip already at 4.0 ceiling normalized toward a louder target is a no-op (applied == false).
	let quiet = write_wav_fixture("norm_cap4", 48_000, 0x3, 1_000.0, 0.02);
	let (cap_session, _cap_seq, cap_clip) = setup_audio_sequence("ClipCap4", &quiet.0);
	assert!(cap_session.set_clip_gain(cap_clip, 4.0));
	quercus_engine_rs::node::undo_clear();
	let cap_undo = quercus_engine_rs::node::undo_count();
	let capped_noop = cap_session
		.normalize_clip_loudness(cap_clip, -6.0, None)
		.expect("already capped clip");
	assert!(!capped_noop.applied);
	assert!((capped_noop.gain_db).abs() < 1e-9);
	assert!((capped_noop.linear_gain - 1.0).abs() < 1e-9);
	assert_eq!(quercus_engine_rs::node::undo_count(), cap_undo);

	// 5. Clip with enabled Limiter is rejected without pushing an undo row;
	//    disabling the Limiter allows clip normalization to succeed.
	assert!(cap_session.set_clip_gain(cap_clip, 1.0));
	assert!(cap_session.add_clip_audio_effect(cap_clip, AUDIO_LIMITER_ID, 0));
	quercus_engine_rs::node::undo_clear();
	let lim_undo = quercus_engine_rs::node::undo_count();
	assert_eq!(
		cap_session.normalize_clip_loudness(cap_clip, -14.0, Some(-1.0)),
		None
	);
	assert_eq!(quercus_engine_rs::node::undo_count(), lim_undo);

	assert!(cap_session.set_clip_audio_effect_enabled(cap_clip, 0, false));
	let enabled_after_disable = cap_session
		.normalize_clip_loudness(cap_clip, -20.0, Some(-1.0))
		.expect("disabled limiter allows clip normalization");
	assert!(enabled_after_disable.applied);
}

#[test]
fn track_audio_effects_parity_isolation_ordering_and_mute_solo() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	// --- 1. Preview / Export / Loudness parity with track-level effects ---
	let tone = write_wav_fixture("track_fx_tone", 48_000, 0x3, 1_000.0, 0.4);
	let (session, sequence, _clip0) = setup_audio_sequence("TrackFxParity", &tone.0);
	let track0 = session
		.snapshot()
		.sequences
		.first()
		.expect("sequence")
		.tracks
		.iter()
		.find(|t| t.kind == Some(TrackKind::Audio))
		.expect("audio track 0")
		.id;

	let dry_loudness = session.measure_loudness(one_sec()).expect("dry loudness");

	assert!(session.add_track_audio_effect(track0, AUDIO_VOLUME_ID, 0));
	assert!(session.set_track_audio_effect_param(track0, 0, "volume_in", 0.5));

	let preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let exported =
		export_and_decode_wav(&session.project(), sequence, "track_fx_parity", 48_000, 0x3);
	let wet_loudness = session.measure_loudness(one_sec()).expect("wet loudness");

	let (s_start, s_end) = frame_range(48_000, 0.1, 0.9);
	let preview_rms = channel_rms(&preview.samples(), 2, 0, s_start, s_end);
	let export_rms = channel_rms(&exported.samples(), 2, 0, s_start, s_end);
	assert!(
		(preview_rms - export_rms).abs() < 1e-3,
		"preview/export RMS mismatch with track effect: preview={preview_rms}, export={export_rms}"
	);
	let expected_rms = 0.2 * std::f32::consts::FRAC_1_SQRT_2;
	assert!(
		(preview_rms - expected_rms).abs() < 0.01,
		"expected halved track RMS ~{expected_rms}, got {preview_rms}"
	);
	// Halving linear gain lowers loudness by ~6.02 dB.
	assert!(
		((dry_loudness.integrated_lufs - wet_loudness.integrated_lufs) - 6.02).abs() < 0.3,
		"expected ~6 dB loudness drop, dry={} wet={}",
		dry_loudness.integrated_lufs,
		wet_loudness.integrated_lufs
	);

	// Loudness normalization accounts for active track effects and stays consistent with export.
	let norm = session
		.normalize_loudness(one_sec(), -14.0, Some(-1.0))
		.expect("normalize with track effects");
	assert!(norm.applied);
	let post_norm = session
		.measure_loudness(one_sec())
		.expect("post-norm loudness");
	assert!(
		(post_norm.integrated_lufs - (-14.0)).abs() < 0.5,
		"expected ~-14 LUFS after normalization, got {}",
		post_norm.integrated_lufs
	);
	let norm_preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let norm_export = export_and_decode_wav(
		&session.project(),
		sequence,
		"track_fx_norm_parity",
		48_000,
		0x3,
	);
	let norm_prev_rms = channel_rms(&norm_preview.samples(), 2, 0, s_start, s_end);
	let norm_exp_rms = channel_rms(&norm_export.samples(), 2, 0, s_start, s_end);
	assert!(
		(norm_prev_rms - norm_exp_rms).abs() < 1e-3,
		"post-norm preview/export mismatch: preview={norm_prev_rms} export={norm_exp_rms}"
	);

	// --- 2. Track isolation & Clip -> Track -> Master-Bus ordering ---
	let iso_tone = write_wav_fixture("track_fx_iso", 48_000, 0x3, 1_000.0, 0.4);
	let (iso, iso_seq, iso_clip0) = setup_audio_sequence("TrackFxIsolation", &iso_tone.0);
	let fps = iso
		.snapshot()
		.sequences
		.first()
		.map(|s| s.frame_rate)
		.unwrap_or(Rational::new(25, 1));
	let one_sec_ticks = (fps.num as f64 / fps.den.max(1) as f64).round().max(1.0) as i64;
	let footage1 = iso
		.project()
		.import_footage(iso_tone.0.to_str().expect("utf-8 iso path"))
		.expect("import second track footage");
	let iso_clip1 = iso
		.execute(EditCommand::PlaceFootageClip {
			footage: footage1,
			kind: TrackKind::Audio,
			track_index: 1,
			in_ts: 0,
			out_ts: one_sec_ticks,
			media_in_ts: 0,
		})
		.expect("place track 1 clip")
		.primary
		.expect("track 1 clip id");

	let audio_tracks: Vec<NodeId> = iso
		.snapshot()
		.sequences
		.first()
		.expect("iso sequence")
		.tracks
		.iter()
		.filter(|t| t.kind == Some(TrackKind::Audio))
		.map(|t| t.id)
		.collect();
	assert!(audio_tracks.len() >= 2);
	let t0 = audio_tracks[0];
	let t1 = audio_tracks[1];

	// Route clip 0 hard-left (L only) and clip 1 hard-right (R only) so each
	// track's signal is independently observable in stereo channels.
	assert!(iso.set_clip_pan(iso_clip0, -1.0));
	assert!(iso.set_clip_pan(iso_clip1, 1.0));

	// Non-commutative Clip -> Track -> Master-Bus chain on track 0:
	// Clip 0: 0.4 * clip Volume(2.5) = 1.0 on L (0 on R).
	// Track 0: Limiter ceiling_db = -6.0 (~0.501 linear) caps L to ~0.501 without affecting R!
	// Master Bus: Volume(0.5) halves both L (~0.25) and R (0.4 * 0.5 = 0.20).
	assert!(iso.add_clip_audio_effect(iso_clip0, AUDIO_VOLUME_ID, 0));
	assert!(iso.set_clip_audio_effect_param(iso_clip0, 0, "volume_in", 2.5));
	assert!(iso.add_track_audio_effect(t0, AUDIO_LIMITER_ID, 0));
	assert!(iso.set_track_audio_effect_param(t0, 0, "ceiling_db", -6.0));
	assert!(iso.add_audio_bus_effect(AUDIO_VOLUME_ID, 0));
	assert!(iso.set_audio_bus_effect_param(0, "volume_in", 0.5));

	let ordered = render_sequence_block(&iso.project(), iso_seq, 48_000, 0x3);
	let samples = ordered.samples();
	let peak_l = channel_peak(&samples, 2, 0, s_start, s_end);
	let peak_r = channel_peak(&samples, 2, 1, s_start, s_end);
	// L: clip(1.0) -> track limiter(~0.501) -> master volume(0.5) => ~0.251.
	// (If master volume ran before track limiter, L would be ~0.50 instead!)
	assert!(
		(peak_l - 0.251).abs() < 0.03,
		"expected L peak ~0.251 from Clip->Track->Master order, got {peak_l}"
	);
	// R: track 1 has no track limiter -> 0.4 * master volume(0.5) = 0.20.
	assert!(
		(peak_r - 0.20).abs() < 0.02,
		"expected R peak ~0.20 unaffected by track 0 limiter, got {peak_r}"
	);

	// --- 3. Muted / non-solo track with track effects contributes zero output ---
	iso.execute(EditCommand::SetTrackMuted {
		track: t0,
		muted: true,
	})
	.expect("mute track 0");
	let muted_block = render_sequence_block(&iso.project(), iso_seq, 48_000, 0x3);
	assert!(
		channel_peak(&muted_block.samples(), 2, 0, s_start, s_end) < 1e-6,
		"muted track with track effects must contribute zero on L"
	);
	assert!(
		(channel_peak(&muted_block.samples(), 2, 1, s_start, s_end) - 0.20).abs() < 0.02,
		"unmuted track 1 must remain audible"
	);

	// Unmute track 0, solo track 1: non-solo track 0 with track effects must contribute zero.
	iso.execute(EditCommand::SetTrackMuted {
		track: t0,
		muted: false,
	})
	.expect("unmute track 0");
	iso.execute(EditCommand::SetTrackSolo {
		track: t1,
		solo: true,
	})
	.expect("solo track 1");
	let solo_block = render_sequence_block(&iso.project(), iso_seq, 48_000, 0x3);
	assert!(
		channel_peak(&solo_block.samples(), 2, 0, s_start, s_end) < 1e-6,
		"non-solo track with track effects must contribute zero on L"
	);
	assert!(
		(channel_peak(&solo_block.samples(), 2, 1, s_start, s_end) - 0.20).abs() < 0.02,
		"soloed track 1 must remain audible"
	);

	// Muting soloed track 1 leaves no audible track at all: exact silence.
	iso.execute(EditCommand::SetTrackMuted {
		track: t1,
		muted: true,
	})
	.expect("mute soloed track 1");
	let silent_block = render_sequence_block(&iso.project(), iso_seq, 48_000, 0x3);
	assert!(
		silent_block.samples().iter().all(|&s| s == 0.0),
		"when no track is audible, output must be exact 0.0 silence"
	);
}

#[test]
fn explicit_sidechain_ducking_e2e_preview_export_save_mute_and_track_remove_undo() {
	let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
	init_render();

	let music_wav = write_wav_fixture("sc_e2e_music", 48_000, 0x3, 440.0, 0.5);
	let dialogue_wav = write_wav_fixture("sc_e2e_dialogue", 48_000, 0x3, 1_000.0, 0.25);

	// Track 0 = music (L only), Track 1 = dialogue (R only): reversed order!
	let (session, sequence, clip_music) =
		setup_audio_sequence("ExplicitSidechainE2E", &music_wav.0);
	let fps = session
		.snapshot()
		.sequences
		.first()
		.map(|s| s.frame_rate)
		.unwrap_or(Rational::new(25, 1));
	let one_sec_ticks = (fps.num as f64 / fps.den.max(1) as f64).round().max(1.0) as i64;
	let footage_dialogue = session
		.project()
		.import_footage(dialogue_wav.0.to_str().expect("utf-8 dialogue path"))
		.expect("import dialogue footage");
	let clip_dialogue = session
		.execute(EditCommand::PlaceFootageClip {
			footage: footage_dialogue,
			kind: TrackKind::Audio,
			track_index: 1,
			in_ts: 0,
			out_ts: one_sec_ticks,
			media_in_ts: 0,
		})
		.expect("place dialogue clip on track 1")
		.primary
		.expect("dialogue clip id");

	let audio_tracks: Vec<NodeId> = session
		.snapshot()
		.sequences
		.first()
		.expect("sequence")
		.tracks
		.iter()
		.filter(|t| t.kind == Some(TrackKind::Audio))
		.map(|t| t.id)
		.collect();
	assert!(audio_tracks.len() >= 2);
	let t_music = audio_tracks[0];
	let t_dialogue = audio_tracks[1];

	// Pan music hard-left and dialogue hard-right so each track is measured independently.
	assert!(session.set_clip_pan(clip_music, -1.0));
	assert!(session.set_clip_pan(clip_dialogue, 1.0));

	// Track 1 (dialogue) gets Volume(2.0) -> post-FX peak 0.5 (-6 dBFS), crossing -10 dBFS threshold.
	assert!(session.add_track_audio_effect(t_dialogue, AUDIO_VOLUME_ID, 0));
	assert!(session.set_track_audio_effect_param(t_dialogue, 0, "volume_in", 2.0));

	// Track 0 (music) gets Ducking targeting Track 1 explicitly.
	assert!(session.add_track_audio_effect(t_music, AUDIO_DUCKING_ID, 0));
	assert!(session.set_track_audio_effect_param(t_music, 0, "threshold_db", -10.0));
	assert!(session.set_track_audio_effect_param(t_music, 0, "amount_db", -12.0));
	assert!(session.set_track_audio_effect_param(t_music, 0, "attack_ms", 1.0));
	assert!(session.set_track_audio_effect_param(t_music, 0, "release_ms", 10.0));

	// Validation via Rust SDK: self-target and invalid target rejected.
	assert!(!session.set_track_audio_effect_sidechain_track(t_music, 0, Some(t_music)));
	assert!(!session.set_track_audio_effect_sidechain_track(t_music, 0, Some(NodeId::INVALID)));
	assert!(session.set_track_audio_effect_sidechain_track(t_music, 0, Some(t_dialogue)));
	assert_eq!(
		session.track_audio_effect_sidechain_track(t_music, 0),
		Some(t_dialogue)
	);
	let track_fx = session.track_audio_effects(t_music);
	assert_eq!(track_fx.len(), 1);
	assert_eq!(track_fx[0].sidechain_track, Some(t_dialogue));

	// 1. Preview & Export parity: Track 0 music (L) MUST be ducked by Track 1 dialogue (R)
	//    even though Track 0 precedes Track 1.
	let (s_start, s_end) = (12_000, 36_000);
	let preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let export = export_and_decode_wav(
		&session.project(),
		sequence,
		"sidechain_e2e_parity",
		48_000,
		0x3,
	);
	let prev_l = channel_rms(&preview.samples(), 2, 0, s_start, s_end);
	let prev_r = channel_rms(&preview.samples(), 2, 1, s_start, s_end);
	let exp_l = channel_rms(&export.samples(), 2, 0, s_start, s_end);
	let exp_r = channel_rms(&export.samples(), 2, 1, s_start, s_end);
	// Unducked 0.5 sine RMS is ~0.3535; -12 dB ducked RMS is ~0.089.
	assert!(
		prev_l < 0.15,
		"Track 0 music L must duck against Track 1 post-FX dialogue, got RMS={prev_l}"
	);
	assert!(
		(prev_r - 0.3535).abs() < 0.03,
		"Track 1 boosted dialogue R must stay ~0.3535 RMS, got {prev_r}"
	);
	assert!(
		(prev_l - exp_l).abs() < 1e-3 && (prev_r - exp_r).abs() < 1e-3,
		"preview/export mismatch: preview=({prev_l}, {prev_r}) export=({exp_l}, {exp_r})"
	);

	// 2. Muting dialogue track degrades explicit target to Silent -> music returns to unducked (~0.3535 RMS).
	session
		.execute(EditCommand::SetTrackMuted {
			track: t_dialogue,
			muted: true,
		})
		.expect("mute dialogue");
	let muted_preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let muted_l = channel_rms(&muted_preview.samples(), 2, 0, s_start, s_end);
	assert!(
		(muted_l - 0.3535).abs() < 0.03,
		"muting sidechain target must stop ducking (Silent, no fallback), got RMS={muted_l}"
	);
	session
		.execute(EditCommand::SetTrackMuted {
			track: t_dialogue,
			muted: false,
		})
		.expect("unmute dialogue");

	// 3. Save .ove and reopen: sidechain_track remaps and persists cleanly on both track and clip.
	assert!(session.add_clip_audio_effect(clip_music, AUDIO_DUCKING_ID, 0));
	assert!(session.set_clip_audio_effect_enabled(clip_music, 0, false));
	assert!(session.set_clip_audio_effect_sidechain_track(clip_music, 0, Some(t_dialogue)));
	assert_eq!(
		session.clip_audio_effect_sidechain_track(clip_music, 0),
		Some(t_dialogue)
	);
	assert_eq!(
		session.clip_audio(clip_music).expect("clip audio").effects[0].sidechain_track,
		Some(t_dialogue)
	);

	let ove_path = std::env::temp_dir()
		.join(format!("quercus_sidechain_e2e_{}.ove", std::process::id()))
		.to_string_lossy()
		.into_owned();
	session.save(&ove_path).expect("save project");
	let reopened = EditorSession::open(&ove_path).expect("reopen project");
	let _ = std::fs::remove_file(&ove_path);

	let reopened_seq = reopened
		.snapshot()
		.sequences
		.first()
		.expect("reopened seq")
		.id;
	let reopened_audio_tracks: Vec<NodeId> = reopened
		.snapshot()
		.sequences
		.first()
		.expect("reopened seq")
		.tracks
		.iter()
		.filter(|t| t.kind == Some(TrackKind::Audio))
		.map(|t| t.id)
		.collect();
	let rt_music = reopened_audio_tracks[0];
	let rt_dialogue = reopened_audio_tracks[1];
	assert_eq!(
		reopened.track_audio_effects(rt_music)[0].sidechain_track,
		Some(rt_dialogue)
	);
	let reopened_preview = render_sequence_block(&reopened.project(), reopened_seq, 48_000, 0x3);
	let reopened_l = channel_rms(&reopened_preview.samples(), 2, 0, s_start, s_end);
	assert!(
		reopened_l < 0.15,
		"reopened project must preserve explicit sidechain ducking, got L RMS={reopened_l}"
	);

	// 4. Delete dialogue track -> music renders safely unducked; Undo restores routing and ducking!
	session
		.execute(EditCommand::RemoveTrack { track: t_dialogue })
		.expect("remove dialogue track");
	let deleted_preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let deleted_l = channel_rms(&deleted_preview.samples(), 2, 0, s_start, s_end);
	assert!(
		(deleted_l - 0.3535).abs() < 0.03,
		"deleted sidechain target must render safely unducked, got L RMS={deleted_l}"
	);
	assert!(quercus_engine_rs::node::undo());
	let restored_preview = render_sequence_block(&session.project(), sequence, 48_000, 0x3);
	let restored_l = channel_rms(&restored_preview.samples(), 2, 0, s_start, s_end);
	assert!(
		restored_l < 0.15,
		"undoing target track removal must automatically restore sidechain ducking, got L RMS={restored_l}"
	);
}
