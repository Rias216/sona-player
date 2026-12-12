//! Media3 calls run on the controller's application looper.
use crate::{catalog::Track, commands::Command, media::{self,Event,Snapshot}};
use anyhow::Result;
use jni::{Env,EnvUnowned,objects::{JClass,JObject,JString,JValue::*},sys::{jboolean,jlong}};

macro_rules! call {
    ($env:ident,$object:expr,$method:literal,$sig:literal $(,$arg:expr)*) => {
        $env.call_method($object,jni::jni_str!($method),jni::jni_sig!($sig),&[$($arg),*])?
    }
}

fn items<'a>(env:&mut Env<'a>,tracks:&[Track])->Result<JObject<'a>> {
    let list=env.new_object(jni::jni_str!("java/util/ArrayList"),jni::jni_sig!("(I)V"),&[Int(tracks.len() as i32)])?;
    for track in tracks {
        let json=serde_json::to_string(track)?;
        let artwork=if track.thumbnail.starts_with("https://"){track.thumbnail.clone()}else{format!("https://i.ytimg.com/vi/{}/hqdefault.jpg",track.id)};
        env.with_local_frame(12,|env|->jni::errors::Result<()>{
            let args=[&track.id,&track.title,&track.artist,&track.album,&artwork,&json].map(|s|env.new_string(s).map(JObject::from));
            let [id,title,artist,album,art,json]=args;
            env.call_static_method(jni::jni_str!("app/sona/player/SonaActivity"),jni::jni_str!("addItem"),
                jni::jni_sig!("(Ljava/util/List;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
                &[Object(&list),Object(&id?),Object(&title?),Object(&artist?),Object(&album?),Object(&art?),Object(&json?)])?;
            Ok(())
        })?;
    }
    Ok(list)
}

fn queue(env:&mut Env,player:&JObject)->Result<Vec<Track>>{
    let count=call!(env,player,"getMediaItemCount","()I").i()?;
    (0..count).map(|i|{
        let text=env.with_local_frame(4,|env|->jni::errors::Result<String>{
            let value=env.call_static_method(jni::jni_str!("app/sona/player/SonaActivity"),jni::jni_str!("trackJson"),
                jni::jni_sig!("(Landroidx/media3/common/Player;I)Ljava/lang/String;"),&[Object(player),Int(i)])?.l()?;
            JString::cast_local(env,value)?.try_to_string(env)
        })?;
        Ok(serde_json::from_str(&text)?)
    }).collect()
}

fn run(env:&mut Env,activity:&JObject,p:&JObject,cmd:Command)->Result<()> {
    use Command::*;
    const IDLE:i32=1;
    const ENDED:i32=4;
    let count=call!(env,p,"getMediaItemCount","()I").i()? as usize;
    let index=call!(env,p,"getCurrentMediaItemIndex","()I").i()?;
    let state=call!(env,p,"getPlaybackState","()I").i()?;
    match cmd {
        Snapshot=>{call!(env,activity,"refreshQueue","()V");}
        Replace(tracks,i,pos,play)=>{
            let list=items(env,&tracks)?;
            let start=pos.map_or(i64::MIN+1,|ms|ms as i64); // C.TIME_UNSET
            call!(env,p,"setMediaItems","(Ljava/util/List;IJ)V",Object(&list),Int(i as i32),Long(start));
            call!(env,p,"setPlayWhenReady","(Z)V",Bool(play));
            call!(env,p,"prepare","()V");
        }
        Append(tracks,next)=>{
            let list=items(env,&tracks)?;
            let at=if next && count>0 {index+1}else{count as i32};
            call!(env,p,"addMediaItems","(ILjava/util/List;)V",Int(at),Object(&list));
            if count==0 {call!(env,p,"prepare","()V");}
        }
        Jump(i) if i<count=>{
            call!(env,p,"seekToDefaultPosition","(I)V",Int(i as i32));
            if state==IDLE {call!(env,p,"prepare","()V");}
            call!(env,p,"play","()V");
        }
        Remove(i) if i<count=>{call!(env,p,"removeMediaItem","(I)V",Int(i as i32));}
        Move(i,j) if i<count && j<count=>{call!(env,p,"moveMediaItem","(II)V",Int(i as i32),Int(j as i32));}
        ClearUpcoming if count>0=>{call!(env,p,"removeMediaItems","(II)V",Int((index+1).max(0)),Int(count as i32));}
        Toggle | Play=>{
            if matches!(cmd,Toggle) && state!=IDLE && state!=ENDED && call!(env,p,"getPlayWhenReady","()Z").z()? {
                call!(env,p,"pause","()V");
            } else {
                if state==ENDED {call!(env,p,"seekTo","(J)V",Long(0));}
                if state==IDLE {call!(env,p,"prepare","()V");}
                call!(env,p,"play","()V");
            }
        }
        Seek(ms) if (index as usize)<count=>{
            if state==IDLE {call!(env,p,"prepare","()V");}
            call!(env,p,"seekTo","(IJ)V",Int(index),Long(ms as i64));
        }
        Pause=>{call!(env,p,"pause","()V");}
        Next=>{call!(env,p,"seekToNextMediaItem","()V");}
        Previous=>{call!(env,p,"seekToPrevious","()V");}
        Shuffle(enabled)=>{call!(env,p,"setShuffleModeEnabled","(Z)V",Bool(enabled));}
        Repeat(mode)=>{call!(env,p,"setRepeatMode","(I)V",Int(mode.into()));}
        Volume(level)=>{call!(env,p,"setVolume","(F)V",Float(level));}
        _=>{}
    }
    Ok(())
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_runCommand<'a>(mut env:EnvUnowned<'a>,activity:JObject<'a>,player:JObject<'a>,name:JString<'a>,payload:JString<'a>,value:jlong) {
    env.with_env(|env|->jni::errors::Result<()>{
        let name=name.try_to_string(env)?;
        let payload=payload.try_to_string(env)?;
        if let Err(e)=Command::parse(&name,&payload,value as u64).and_then(|cmd|run(env,&activity,&player,cmd)) {
            media::emit(Event::PlaybackError(e.to_string()));
        }
        Ok(())
    }).resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_parseItems<'a>(mut env:EnvUnowned<'a>,_:JClass<'a>,payload:JString<'a>)->jni::sys::jobject{
    env.with_env(|env|->jni::errors::Result<_>{
        let tracks:Vec<Track>=serde_json::from_str(&payload.try_to_string(env)?).unwrap_or_default();
        Ok(items(env,&tracks).map_or(std::ptr::null_mut(),|list|list.into_raw()))
    }).resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_serializeQueue<'a>(mut env:EnvUnowned<'a>,_:JClass<'a>,p:JObject<'a>)->jni::sys::jstring{
    env.with_env(|env|->jni::errors::Result<_>{
        let result=queue(env,&p).and_then(|q|Ok(serde_json::to_string(&q)?));
        match result {
            Ok(json)=>Ok(env.new_string(json)?.into_raw()),
            Err(e)=>{log::warn!("Queue metadata: {e}");env.throw_new(jni::jni_str!("org/json/JSONException"),jni::jni_str!("Invalid queue metadata"))?; Ok(std::ptr::null_mut())}
        }
    }).resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativePlaybackSnapshot<'a>(mut env:EnvUnowned<'a>,_:JClass<'a>,p:JObject<'a>,dirty:jboolean,error:JString<'a>)->jboolean{
    env.with_env(|env|->jni::errors::Result<_>{
        let state=call!(env,&p,"getPlaybackState","()I").i()?;
        let mut snapshot=Snapshot{
            index:call!(env,&p,"getCurrentMediaItemIndex","()I").i()?.max(0) as usize,
            playing:call!(env,&p,"isPlaying","()Z").z()?,
            wants_play:call!(env,&p,"getPlayWhenReady","()Z").z()?,
            buffering:state==2,ended:state==4,
            has_next:call!(env,&p,"hasNextMediaItem","()Z").z()?,
            position:call!(env,&p,"getCurrentPosition","()J").j()?.max(0) as u64,
            sampled_at:Some(std::time::Instant::now()),
            duration:call!(env,&p,"getDuration","()J").j()?.max(0) as u64,
            shuffle:call!(env,&p,"getShuffleModeEnabled","()Z").z()?,
            repeat:call!(env,&p,"getRepeatMode","()I").i()? as u8,
            error:if error.is_null(){None}else{Some(error.try_to_string(env)?)},
            ..Default::default()
        };
        if dirty {
            match queue(env,&p) {
                Ok(q)=>snapshot.queue=q,
                Err(e)=>{media::emit(Event::PlaybackError(e.to_string()));return Ok(false);}
            }
        }
        media::emit(Event::Playback{snapshot,queue_changed:dirty});
        Ok(true)
    }).resolve::<jni::errors::LogErrorAndDefault>()
}
