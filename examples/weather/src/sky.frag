#version 300 es
precision highp float;
uniform vec2 size;
uniform float time;
uniform int mode; // clear, cloudy, rain, snow
uniform float night;
out vec4 color;

float hash(vec2 p) {
    vec3 p3=fract(p.xyx*vec3(.1031,.11369,.13787));
    p3+=dot(p3,p3.yzx+19.19);
    return fract((p3.x+p3.y)*p3.z);
}
float noise(vec2 p) {
    vec2 i=floor(p), f=fract(p); f=f*f*(3.-2.*f);
    return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),
               mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);
}
float mist(vec2 p) {
    float n=0., a=.55;
    for(int i=0;i<5;i++){
        n+=a*noise(p); p=mat2(1.72,1.17,-1.17,1.72)*p+8.; a*=.51;
    }
    return n;
}
float snow(vec2 p,float scale,float t) {
    p*=scale;
    p+=vec2(-.4*t+sin(t*.4+p.y*.2)*.34,t);
    vec2 id=floor(p);
    float a=hash(id);
    vec2 flake=fract(p)-.2-.6*vec2(a,hash(id+3.1));
    return (1.-smoothstep(.01,.025+.06*a,length(flake)))*a;
}
float rain(vec2 p,float scale,float t) {
    vec2 q=vec2(p.x-p.y*.22,p.y+t*1.3)*vec2(scale,scale*.08);
    float a=hash(floor(q));
    vec2 d=fract(q);
    return smoothstep(.6,.98,a)*(1.-smoothstep(0.,.13,abs(d.x-.5)))*(1.-d.y);
}
void main(){
    vec2 uv=gl_FragCoord.xy/size;
    float aspect=size.x/size.y;
    vec2 p=vec2((uv.x-.5)*aspect,uv.y);
    float t=time;
    float overcast=mode==0?0.:mode==1?.70:1.;
    vec3 top=mix(vec3(.13,.31,.62),vec3(.18,.30,.44),overcast);
    vec3 low=mix(vec3(1.,.56,.42),vec3(.64,.76,.84),overcast);
    if(mode==3){top=vec3(.26,.39,.58);low=vec3(.82,.86,.93);}
    top=mix(top,vec3(.025,.04,.15),night);
    low=mix(low,vec3(.25,.32,.51),night);
    vec3 mid=mix(vec3(.52,.56,.83),vec3(.42,.55,.68),overcast);
    mid=mix(mid,vec3(.07,.13,.29),night);
    float y=uv.y;
    vec3 sky=mix(low,mid,smoothstep(.38,.69,y));
    sky=mix(sky,top,smoothstep(.55,1.06,y));
    vec2 sun=vec2(.26*aspect,.505);
    float r=length(p-sun);
    vec3 shine=mix(vec3(1.,.76,.45),vec3(.64,.78,1.),night);
    float halo=exp(-r*4.3)*(1.-overcast)*(.84-.6*night);
    sky+=shine*halo*.82;
    if(night>.5) {
        vec2 star=p*210.;
        sky+=smoothstep(.988,1.,hash(floor(star)))*(1.-smoothstep(.0,.25,length(fract(star)-.5)))*.58;
    }
    sky=mix(sky,vec3(1.48,1.42,1.23),(1.-overcast)*(1.-smoothstep(.032,.034,r)));
    // Clouds ease across the valley. A darker upper bank builds before precipitation.
    vec2 q=p*vec2(2.1,5.2)-vec2(t*.012,0.);
    float cloud=mist(q+vec2(0.,3.7));
    float body=smoothstep(.59-overcast*.3,.81-overcast*.18,cloud);
    vec3 vapor=mix(vec3(1.,.83,.77),vec3(.96,.97,1.),overcast);
    vapor=mix(vapor,vec3(.21,.27,.45),night);
    sky=mix(sky,vapor+shine*halo*.4,body*(.75-.45*overcast));
    sky-=overcast*vec3(.19,.20,.22)*smoothstep(.43,.85,cloud)*smoothstep(.38,.94,y);
    // Layered headlands, getting darker and more detailed towards the viewer.
    vec3 scene=sky;
    for(int j=0;j<4;j++){
        float i=float(j);
        float x=p.x*1.6+10.*i;
        float rough=mist(vec2(x*3.,i+4.))-.5;
        float hill=.38-.065*i+(.09+.024*i)*abs(uv.x-.55)*2.+rough*.19;
        hill+=.015*sin(x*15.)+.003*noise(vec2(x*120.,i));
        if(j>1) hill+=.012*hash(vec2(floor(x*500.),i));
        vec3 land=mix(vec3(.44,.39,.59),vec3(.035,.09,.18),i/3.);
        land=mix(land,vec3(.32,.44,.54)*(1.-i*.26),overcast);
        land*=1.-.58*night;
        land+=shine*halo*(.76-i*.2);
        land+=low*clamp((hill-y)*1.85,0.,.24);
        scene=mix(scene,land,1.-smoothstep(hill-.001,hill+.001,y));
    }
    float lake=.226-.126*pow(abs(uv.x-.58)*1.84,1.6)+.008*noise(p*30.);
    if(y<lake){
        float ripple=noise(p*vec2(11.,310.)-vec2(t*.45,t*.8));
        float band=exp(-abs(p.x-sun.x+.07*(ripple-.5))*16.);
        vec3 water=mix(vec3(.025,.079,.16),low,.38*y/.24);
        scene=water+shine*band*ripple*(1.-overcast)*.73+vec3(.14*ripple*y);
    }
    if(mode==2) scene+=vec3(.24*rain(p,74.,t)+.16*rain(p,130.,t*.7));
    if(mode==3) scene+=vec3(.85*snow(p,17.,t*1.35)+.58*snow(p,34.,t*1.75)+.4*snow(p,56.,t*1.9));
    scene*=.99-.18*dot(uv-.5,uv-.5);
    // Keep the central reading legible, including on bright snowy days.
    scene*=1.-.38*exp(-dot(p-vec2(0.,.60),p-vec2(0.,.60))*32.);
    scene+=(hash(gl_FragCoord.xy)-.5)*.024;
    color=vec4(scene,1.);
}
