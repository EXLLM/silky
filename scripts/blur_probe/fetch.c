// cc -O2 scripts/blur_probe/fetch.c -lEGL -lGLESv2 -o /tmp/fetch && EGL_PLATFORM=surfaceless /tmp/fetch
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static double ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return 1000.*t.tv_sec + t.tv_nsec/1e6;
}
static int cmp(const void *a, const void *b) {
    double d=*(const double*)a-*(const double*)b;
    return (d>0)-(d<0);
}
static void attach(GLuint p, GLenum stage, const char *src) {
    GLuint s=glCreateShader(stage);
    glShaderSource(s,1,&src,NULL);
    glCompileShader(s);
    GLint ok;
    glGetShaderiv(s,GL_COMPILE_STATUS,&ok);
    if(!ok){ char log[2048]; glGetShaderInfoLog(s,sizeof log,NULL,log); puts(log); exit(1); }
    glAttachShader(p,s);
}
int main(void) {
    EGLDisplay d=eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if(getenv("DEVICE")){
        EGLDeviceEXT dev[16];
        EGLint count;
        PFNEGLQUERYDEVICESEXTPROC query=(PFNEGLQUERYDEVICESEXTPROC)eglGetProcAddress("eglQueryDevicesEXT");
        int index=atoi(getenv("DEVICE"));
        assert(query && query(16,dev,&count) && index>=0 && index<count);
        d=eglGetPlatformDisplay(EGL_PLATFORM_DEVICE_EXT,dev[index],NULL);
    }
    assert(eglInitialize(d,NULL,NULL));
    EGLConfig cfg;
    EGLint n, attr[]={EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,EGL_RENDERABLE_TYPE,EGL_OPENGL_ES3_BIT,EGL_NONE};
    assert(eglChooseConfig(d,attr,&cfg,1,&n)&&n);
    EGLContext ctx=eglCreateContext(d,cfg,EGL_NO_CONTEXT,(EGLint[]){EGL_CONTEXT_CLIENT_VERSION,3,EGL_NONE});
    int W=getenv("LARGE")?1920:320,H=getenv("LARGE")?1080:640;
    EGLSurface surf=eglCreatePbufferSurface(d,cfg,(EGLint[]){EGL_WIDTH,W,EGL_HEIGHT,H,EGL_NONE});
    assert(eglMakeCurrent(d,surf,surf,ctx));
    puts((char*)glGetString(GL_RENDERER));
    GLuint p=glCreateProgram();
    attach(p,GL_VERTEX_SHADER,"#version 300 es\nvoid main(){gl_Position=vec4(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.,0.,1.);}");
    attach(p,GL_FRAGMENT_SHADER,"#version 300 es\nprecision highp float; uniform sampler2D src; uniform int count; uniform vec2 direction; uniform vec2 taps[128]; uniform sampler2D avg8; uniform int mode; out vec4 c;"
        "void main(){c=vec4(0); if(mode==1){for(int i=0;i<4;i++) c+=.25*textureLod(src,(gl_FragCoord.xy+direction*(2.*float(i)+.5))/vec2(textureSize(src,0)),0.);return;}"
        "if(mode==2){for(int i=0;i<19;i++) c+=textureLod(src,(gl_FragCoord.xy+direction*(2.*float(i)+.5))/vec2(textureSize(src,0)),0.)*(.88/19.);"
        "for(int i=0;i<23;i++) c+=textureLod(avg8,(gl_FragCoord.xy+direction*(38.+8.*float(i)))/vec2(textureSize(src,0)),0.)*(.12/23.);return;}"
        "for(int i=0;i<count;i++) c+=textureLod(src,(gl_FragCoord.xy+direction*taps[i].x)/vec2(textureSize(src,0)),0.)*taps[i].y;}");
    glLinkProgram(p);
    glUseProgram(p);
    GLuint tex;
    glGenTextures(1,&tex);
    glBindTexture(GL_TEXTURE_2D,tex);
    unsigned char *data=malloc(W*H*4);
    for(size_t i=0;i<W*H*4;i++) data[i]=rand()%256;
    glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA8,W,H,0,GL_RGBA,GL_UNSIGNED_BYTE,data);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,GL_LINEAR);
    int vertical=getenv("VERTICAL")!=NULL;
    glUniform2f(glGetUniformLocation(p,"direction"),!vertical,vertical);
    printf("%dx%d %s\n",W,H,vertical?"vertical":"horizontal");
    GLuint avg,fb;
    glActiveTexture(GL_TEXTURE1);
    glGenTextures(1,&avg);
    glBindTexture(GL_TEXTURE_2D,avg);
    glTexStorage2D(GL_TEXTURE_2D,1,GL_RGBA16F,W,H);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,GL_LINEAR);
    glGenFramebuffers(1,&fb);
    glBindFramebuffer(GL_FRAMEBUFFER,fb);
    glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,avg,0);
    assert(glCheckFramebufferStatus(GL_FRAMEBUFFER)==GL_FRAMEBUFFER_COMPLETE);
    glBindFramebuffer(GL_FRAMEBUFFER,0);
    glUniform1i(glGetUniformLocation(p,"avg8"),1);
    GLint mode=glGetUniformLocation(p,"mode");
    int counts[]={0,16,24,32,48,64,110};
    double times[7][51];
    for(int r=-10;r<51;r++) for(int j=0;j<7;j++) {
        int i=(j+r+14)%7, k=counts[i];
        float taps[256];
        for(int a=0;a<k;a++){taps[2*a]=(a+.5f)*216/k; taps[2*a+1]=1.f/k;}
        glUniform2fv(glGetUniformLocation(p,"taps"),k,taps);
        glUniform1i(glGetUniformLocation(p,"count"),k);
        double t=ms();
        if(!k){
            glBindTexture(GL_TEXTURE_2D,0);
            glBindFramebuffer(GL_FRAMEBUFFER,fb);
            glUniform1i(mode,1);
            glDrawArrays(GL_TRIANGLES,0,3);
            glBindFramebuffer(GL_FRAMEBUFFER,0);
            glBindTexture(GL_TEXTURE_2D,avg);
        }
        glUniform1i(mode,k?0:2);
        glDrawArrays(GL_TRIANGLES,0,3);
        glFinish();
        if(r>=0) times[i][r]=ms()-t;
        assert(glGetError()==GL_NO_ERROR);
    }
    for(int i=0;i<7;i++){
        qsort(times[i],51,sizeof(double),cmp);
        printf("%d taps (0=box8 two-pass)  median %.3f ms p95 %.3f ms\n",counts[i],times[i][25],times[i][48]);
    }
}
